//! H.264 from cameras and other PCs, decoded by Windows' own decoder on the GPU (DXVA),
//! in memory where the GPU refuses, and made BGRA on the caller's device.

use anyhow::{Context, Result, bail};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

use crate::Picture;
use crate::convert::{Converter, Format};
use crate::mf::{MAX_OUTPUTS, Output, Platform, Transform, memory_sample};
use crate::sps::{Color, MAX_SIDE, inspect};

/// Decodes one H.264 stream into BGRA pictures on the device it was made with.
///
/// Microsoft's decoder does the work, on the GPU through D3D11 (DXVA) when the GPU takes
/// the stream, otherwise in memory; either way the video processor makes the pictures
/// BGRA on the GPU. Pictures come out in presentation order, so streams with B-frames
/// (OBS's x264 default) work, and a new sequence parameter set with another size is
/// followed without a gap.
///
/// Needs COM on the calling thread (`aw_encode::mf::MediaFoundation` starts it).
pub struct H264Decoder {
    /// Declared first so it shuts down before the device manager and textures go.
    mft: Transform,
    /// Some while the GPU decodes.
    manager: Option<IMFDXGIDeviceManager>,
    device: ID3D11Device,
    converter: Converter,
    /// The decoder's current output, once it has said.
    format: Option<Format>,
    /// How the colors are meant, from the latest sequence parameter set.
    color: Color,
    /// A sequence parameter set has come by. Pictures before it cannot be decoded.
    started: bool,
    _platform: Platform,
}

impl H264Decoder {
    /// A decoder on `device`, which needs video support
    /// (`D3D11_CREATE_DEVICE_VIDEO_SUPPORT`, as `aw_capture::gpu::Gpu` makes it). It is
    /// made multithread protected, since the decoder uses it from its own threads.
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        Self::open(device, true)
    }

    /// `hardware` false decodes in memory from the start.
    pub(crate) fn open(device: &ID3D11Device, hardware: bool) -> Result<Self> {
        let platform = Platform::start()?;
        let converter = Converter::new(device)?;
        let (mft, manager) = create(device, hardware)?;
        let mut decoder = Self {
            mft,
            manager,
            device: device.clone(),
            converter,
            format: None,
            color: Color::default(),
            started: false,
            _platform: platform,
        };
        // The decoder may only offer output types once it has seen a picture size; then
        // the first output asks for one.
        let _ = decoder.set_output_type();
        decoder.mft.begin()?;
        Ok(decoder)
    }

    /// Whether the GPU decodes. False when it refused and the CPU decodes instead.
    pub fn on_gpu(&self) -> bool {
        self.manager.is_some()
    }

    /// Decodes one access unit in Annex B form, with the sequence and picture parameter
    /// sets in it before each keyframe. `time_us` is when it is shown. Returns the
    /// pictures that are ready, in the order they are shown: with B-frames, the decoder
    /// holds a few back until the pictures before them have come.
    ///
    /// Data that is not H.264 gives an error and leaves the decoder usable. Pictures
    /// before the first keyframe (joining a stream midway) give nothing.
    pub fn decode(&mut self, annex_b: &[u8], time_us: i64) -> Result<Vec<Picture>> {
        let unit = inspect(annex_b)?;
        if let Some(sps) = &unit.sps {
            self.color = sps.color;
            self.started = true;
        }
        if !self.started {
            return Ok(Vec::new());
        }
        let mut pictures = Vec::new();
        match self.feed(annex_b, time_us, &mut pictures) {
            Err(e) if self.on_gpu() && dxva_refused(&e) => {
                // The GPU cannot decode this stream (too large, an unusual profile):
                // decode in memory from here on.
                self.fall_back_to_software()?;
                self.feed(annex_b, time_us, &mut pictures)?;
            }
            result => result?,
        }
        Ok(pictures)
    }

    /// Lets the decoder give every picture it still holds, e.g. at the end of a stream.
    /// It takes new data afterwards.
    pub fn flush(&mut self) -> Result<Vec<Picture>> {
        let mut pictures = Vec::new();
        self.mft
            .drain()
            .context("the H.264 decoder could not finish")?;
        let result = self.take(&mut pictures);
        self.mft.restart();
        result?;
        Ok(pictures)
    }

    fn feed(&mut self, annex_b: &[u8], time_us: i64, pictures: &mut Vec<Picture>) -> Result<()> {
        let sample = memory_sample(annex_b, time_us.saturating_mul(10), 0)?;
        // A full decoder takes data again once its pictures are out; give it a few goes.
        for _ in 0..8 {
            if self
                .mft
                .input(&sample)
                .context("the H.264 decoder refused the data")?
            {
                self.take(pictures)?;
                return Ok(());
            }
            if self.take(pictures)? == 0 {
                break;
            }
        }
        bail!("the H.264 decoder takes no data and gives no pictures")
    }

    /// Takes every picture that is ready. Returns how many outputs there were, format
    /// changes included.
    fn take(&mut self, pictures: &mut Vec<Picture>) -> Result<usize> {
        let mut changes = 0;
        for handled in 0..MAX_OUTPUTS {
            let output = self
                .mft
                .output()
                .context("the H.264 decoder failed on this data")?;
            match output {
                Output::NeedInput => return Ok(handled),
                // Converted at once: the decoder has only so many pictures to hand out.
                Output::Sample(sample) => pictures.push(self.picture(&sample)?),
                Output::FormatChanged => {
                    changes += 1;
                    if changes > 8 {
                        bail!("the H.264 decoder keeps changing its picture format");
                    }
                    self.set_output_type()?;
                }
            }
        }
        bail!("the H.264 decoder does not stop giving pictures")
    }

    /// Chooses NV12 output, in the size the decoder now gives.
    fn set_output_type(&mut self) -> Result<()> {
        let gpu = self.manager.is_some();
        let refused = |e: anyhow::Error| {
            if gpu { e.context(DxvaRefused) } else { e }
        };
        let nv12 = self
            .mft
            .output_type(&MFVideoFormat_NV12)
            .context("the H.264 decoder offers no NV12 pictures")
            .map_err(refused)?;
        unsafe {
            self.mft
                .transform
                .SetOutputType(self.mft.output_id, &nv12, 0)
        }
        .context("the H.264 decoder refused NV12 output")
        .map_err(refused)?;
        self.mft.refresh()?;
        self.format = Some(read_format(&nv12)?);
        Ok(())
    }

    fn picture(&mut self, sample: &IMFSample) -> Result<Picture> {
        let format = self
            .format
            .context("the H.264 decoder gave a picture before saying its size")?;
        let time_us = unsafe { sample.GetSampleTime() }.unwrap_or(0) / 10;
        let buffer = unsafe { sample.GetBufferByIndex(0)? };
        let texture = match buffer.cast::<IMFDXGIBuffer>() {
            Ok(dxgi) => unsafe {
                let mut raw = std::ptr::null_mut();
                dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
                let texture = ID3D11Texture2D::from_raw(raw);
                let slice = dxgi.GetSubresourceIndex()?;
                self.converter
                    .convert(&texture, slice, &format, self.color)?
            },
            Err(_) => self
                .converter
                .convert_memory(&buffer, &format, self.color)?,
        };
        let (width, height) = format.size();
        Ok(Picture {
            texture,
            width,
            height,
            time_us,
        })
    }

    /// Starts again with a decoder that works in memory. Pictures it held are lost; the
    /// next keyframe brings the stream back.
    pub(crate) fn fall_back_to_software(&mut self) -> Result<()> {
        let (mft, manager) = create(&self.device, false)?;
        detach(&self.mft);
        self.mft = mft;
        self.manager = manager;
        self.format = None;
        let _ = self.set_output_type();
        self.mft.begin()?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn pooled(&self) -> usize {
        self.converter.pooled()
    }
}

impl Drop for H264Decoder {
    fn drop(&mut self) {
        if self.manager.is_some() {
            detach(&self.mft);
        }
    }
}

/// Takes our device away from a decoder about to go, so it stops using it.
fn detach(mft: &Transform) {
    unsafe {
        let _ = mft.transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
    }
}

/// The GPU would not decode the stream; decoding in memory may still work.
#[derive(Debug)]
struct DxvaRefused;

impl std::fmt::Display for DxvaRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the GPU cannot decode this H.264")
    }
}

impl std::error::Error for DxvaRefused {}

fn dxva_refused(e: &anyhow::Error) -> bool {
    e.is::<DxvaRefused>()
        || e.chain().any(|cause| {
            cause
                .downcast_ref::<windows::core::Error>()
                .is_some_and(|w| w.code() == MF_E_UNSUPPORTED_D3D_TYPE)
        })
}

/// Microsoft's H.264 decoder, on the GPU if `hardware` and the GPU takes it.
fn create(
    device: &ID3D11Device,
    hardware: bool,
) -> Result<(Transform, Option<IMFDXGIDeviceManager>)> {
    let mft = Transform::create(&CLSID_MSH264DecoderMFT, "H.264 decoder")?;
    unsafe {
        let attributes = mft.transform.GetAttributes()?;
        // Pictures out as soon as they can be shown, not when the buffer of pictures
        // the stream allows for is full.
        let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
        let manager = if hardware && attributes.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 1 {
            gpu_manager(&mft, device)
        } else {
            None
        };

        let input = MFCreateMediaType()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        input.SetUINT32(
            &MF_MT_INTERLACE_MODE,
            MFVideoInterlace_MixedInterlaceOrProgressive.0 as u32,
        )?;
        mft.transform
            .SetInputType(mft.input_id, &input, 0)
            .context("the H.264 decoder refused H.264")?;
        Ok((mft, manager))
    }
}

/// Hands the decoder our device. None if it refuses: it then decodes in memory.
fn gpu_manager(mft: &Transform, device: &ID3D11Device) -> Option<IMFDXGIDeviceManager> {
    unsafe {
        let mut token = 0u32;
        let mut manager = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager).ok()?;
        let manager = manager?;
        manager.ResetDevice(device, token).ok()?;
        match mft
            .transform
            .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
        {
            Ok(()) => Some(manager),
            Err(_) => {
                let _ = mft.transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
                None
            }
        }
    }
}

/// The size of the decoder's pictures and the part of them shown.
fn read_format(media_type: &IMFMediaType) -> Result<Format> {
    unsafe {
        let size = media_type
            .GetUINT64(&MF_MT_FRAME_SIZE)
            .context("the H.264 decoder did not say its picture size")?;
        let frame = ((size >> 32) as u32, size as u32);
        if frame.0 == 0 || frame.1 == 0 || frame.0 > MAX_SIDE || frame.1 > MAX_SIDE + 16 {
            bail!("the H.264 decoder gave pictures of {}x{}", frame.0, frame.1);
        }
        let mut area = (0, 0, frame.0, frame.1);
        let mut aperture = MFVideoArea::default();
        let bytes = std::slice::from_raw_parts_mut(
            (&mut aperture as *mut MFVideoArea).cast::<u8>(),
            size_of::<MFVideoArea>(),
        );
        if media_type
            .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None)
            .is_ok()
        {
            let (x, y) = (aperture.OffsetX.value, aperture.OffsetY.value);
            let (w, h) = (aperture.Area.cx, aperture.Area.cy);
            let fits = x >= 0
                && y >= 0
                && w > 0
                && h > 0
                && x as i64 + w as i64 <= frame.0 as i64
                && y as i64 + h as i64 <= frame.1 as i64;
            if fits {
                area = (x as u32, y as u32, w as u32, h as u32);
            }
        }
        let stride = media_type
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .ok()
            .map(|s| s as i32)
            .filter(|&s| s > 0)
            .map(|s| s as u32);
        Ok(Format {
            frame,
            area,
            stride,
        })
    }
}
