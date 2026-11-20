//! What the decoders share: Media Foundation kept running while one exists, and the
//! plumbing of a synchronous transform (samples in, samples out).

use std::mem::ManuallyDrop;
use std::ptr::null_mut;

use anyhow::{Context, Result, bail};
pub use aw_encode::mf::sample_bytes;
use aw_encode::mf::stream_ids;
use windows::Win32::Foundation::{CO_E_NOTINITIALIZED, REGDB_E_CLASSNOTREG};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{GUID, Interface};

/// The most outputs taken in one go. A decoder holds at most a few dozen pictures, so
/// more means it misbehaves; stopping keeps a bad stream from hanging the caller.
pub const MAX_OUTPUTS: usize = 256;

/// Keeps Media Foundation running while a decoder exists. Startup is counted, so this
/// sits safely next to the app's own `aw_encode::mf::MediaFoundation`.
pub struct Platform(());

impl Platform {
    pub fn start() -> Result<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
            .context("could not start Media Foundation")?;
        Ok(Self(()))
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

/// What one try at taking output gave.
pub enum Output {
    Sample(IMFSample),
    /// The transform wants more input first.
    NeedInput,
    /// The output format changed (a new picture size): choose the output type again.
    FormatChanged,
}

/// A synchronous Media Foundation transform and the stream numbers it uses.
pub struct Transform {
    pub transform: IMFTransform,
    pub input_id: u32,
    pub output_id: u32,
    /// The transform hands out its own samples (pictures on the GPU do).
    provides_samples: bool,
    output_size: u32,
}

impl Transform {
    /// Creates one of Windows' own transforms. `what` names it in errors.
    pub fn create(clsid: &GUID, what: &str) -> Result<Self> {
        let transform: IMFTransform =
            match unsafe { CoCreateInstance(clsid, None, CLSCTX_INPROC_SERVER) } {
                Ok(transform) => transform,
                Err(e) if e.code() == CO_E_NOTINITIALIZED => bail!(
                    "COM is not started on this thread; start Media Foundation first \
                     (aw_encode::mf::MediaFoundation)"
                ),
                Err(e) if e.code() == REGDB_E_CLASSNOTREG => {
                    bail!("Windows has no {what}. Windows N editions need the Media Feature Pack.")
                }
                Err(e) => return Err(e).with_context(|| format!("could not start the {what}")),
            };
        let (input_id, output_id) = stream_ids(&transform);
        Ok(Self {
            transform,
            input_id,
            output_id,
            provides_samples: false,
            output_size: 0,
        })
    }

    /// Reads how output is handed out. Call after every change of output type.
    pub fn refresh(&mut self) -> Result<()> {
        let info = unsafe { self.transform.GetOutputStreamInfo(self.output_id)? };
        let own =
            (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
        self.provides_samples = info.dwFlags & own != 0;
        self.output_size = info.cbSize;
        Ok(())
    }

    pub fn begin(&self) -> Result<()> {
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(())
    }

    /// Asks for everything held to come out; take it with [`Transform::output`].
    pub fn drain(&self) -> Result<()> {
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        Ok(())
    }

    /// After a drain: ready for a new stream.
    pub fn restart(&self) {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
    }

    /// Offers a sample. False when the transform is full and output must be taken first.
    pub fn input(&self, sample: &IMFSample) -> windows::core::Result<bool> {
        match unsafe { self.transform.ProcessInput(self.input_id, sample, 0) } {
            Ok(()) => Ok(true),
            Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn output(&self) -> windows::core::Result<Output> {
        unsafe {
            let own_sample = if self.provides_samples {
                None
            } else {
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(self.output_size.max(4096))?)?;
                Some(sample)
            };
            let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: self.output_id,
                pSample: ManuallyDrop::new(own_sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let result = self.transform.ProcessOutput(0, &mut buffers, &mut status);
            let sample = ManuallyDrop::take(&mut buffers[0].pSample);
            ManuallyDrop::drop(&mut buffers[0].pEvents);
            match result {
                Ok(()) => match sample {
                    Some(sample) => Ok(Output::Sample(sample)),
                    None => Ok(Output::NeedInput),
                },
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Output::NeedInput),
                Err(e)
                    if e.code() == MF_E_TRANSFORM_STREAM_CHANGE
                        || e.code() == MF_E_TRANSFORM_TYPE_NOT_SET =>
                {
                    Ok(Output::FormatChanged)
                }
                Err(e) => Err(e),
            }
        }
    }

    /// The first output type of `subtype` the transform offers now.
    pub fn output_type(&self, subtype: &GUID) -> Option<IMFMediaType> {
        output_types(self)
            .into_iter()
            .find(|t| unsafe { t.GetGUID(&MF_MT_SUBTYPE) }.ok().as_ref() == Some(subtype))
    }
}

/// Every output type the transform offers now.
pub fn output_types(transform: &Transform) -> Vec<IMFMediaType> {
    (0u32..64)
        .map_while(|i| {
            unsafe {
                transform
                    .transform
                    .GetOutputAvailableType(transform.output_id, i)
            }
            .ok()
        })
        .collect()
}

impl Drop for Transform {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

/// Takes outputs until the transform wants input, handing each to `each`. Returns how
/// many outputs (format changes included) there were.
pub fn take_all(
    transform: &mut Transform,
    mut each: impl FnMut(&mut Transform, Output) -> Result<()>,
    what: &str,
) -> Result<usize> {
    for handled in 0..MAX_OUTPUTS {
        let output = transform
            .output()
            .with_context(|| format!("the {what} failed on this data"))?;
        if matches!(output, Output::NeedInput) {
            return Ok(handled);
        }
        each(transform, output)?;
    }
    bail!("the {what} does not stop giving output")
}

/// A sample holding a copy of `data`, at `time` (100 ns units).
pub fn memory_sample(data: &[u8], time: i64, duration: i64) -> Result<IMFSample> {
    let len = u32::try_from(data.len()).context("too much data for one sample")?;
    unsafe {
        let buffer = MFCreateMemoryBuffer(len.max(1))?;
        let mut ptr = null_mut();
        buffer.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(len)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        if duration > 0 {
            sample.SetSampleDuration(duration)?;
        }
        Ok(sample)
    }
}
