//! Windows' own H.264 encoder (the Microsoft H.264 Encoder MFT), on the processor: for
//! PCs without a hardware encoder, or when the user picks it.
//!
//! It is a synchronous MFT that takes NV12 in system memory, so each picture is copied
//! off the GPU through a staging texture. `submit` only queues that copy: with a game
//! running, the GPU takes ~5 ms to get to it (at realtime priority), and waiting there
//! would hold up the next picture. `poll` encodes each picture once its copy is done
//! (~7 ms for a 1080p picture on a 6-core processor) and hands the result out, as the
//! hardware encoder's events do.

use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::ptr::null_mut;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use aw_proto::h264::{NAL_AUD, NAL_IDR, NAL_PPS, NAL_SPS, NalSpan, nal_spans};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11DeviceContext,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::VARIANT;

use crate::h264::{
    EncodedFrame, EncoderConfig, EncoderDevice, EncoderEvent, configure_codec, find_input_type,
    pack, set_output_type,
};
use crate::mf::{sample_bytes, stream_ids};

/// What the software encoder is called wherever encoders are named.
pub const SOFTWARE_NAME: &str = "Software (Microsoft H.264 encoder, on the processor)";

/// Pictures copied off the GPU at once: one being read while the next is copied.
const STAGING: usize = 2;

/// Windows' software H.264 encoder fed with the same D3D11 NV12 textures as `HwEncoder`:
/// low latency, constant bitrate, no B-frames, keyframes on request, and the SPS and PPS
/// before every keyframe so a viewer can start from any of them.
pub struct SwEncoder {
    transform: IMFTransform,
    codec: Option<ICodecAPI>,
    input_id: u32,
    output_id: u32,
    /// Set when the encoder hands out its own samples; otherwise `output` is filled.
    provides_samples: bool,
    output: IMFSample,
    width: u32,
    height: u32,
    /// Pictures are copied here from the GPU, then into memory for the encoder.
    staging: Vec<ID3D11Texture2D>,
    next_staging: usize,
    context: ID3D11DeviceContext,
    /// Pictures on their way off the GPU, oldest first.
    copying: VecDeque<Copying>,
    /// A keyframe was asked for: the next picture submitted is one.
    keyframe_next: bool,
    /// Encoded pictures `poll` has not handed out yet.
    ready: VecDeque<EncodedFrame>,
    /// The latest SPS and PPS (Annex B), put before keyframes that come without them.
    parameter_sets: Vec<u8>,
    /// `begin_drain` was called: no more input.
    draining: bool,
    drained: bool,
    drain_reported: bool,
    pub name: String,
}

/// How many slices, and so threads, Windows' encoder cuts each picture into. Left alone it
/// takes one per logical processor but one (11 on a 6-core, 12-thread processor). Half the
/// logical processors encodes 1080p60 just as fast, about 13 ms a picture, on about 40%
/// less processor time (16 ms a picture against 28), which leaves more for anything else
/// on the same PC: playing the stream there, a game. Fewer than 4 only adds delay. At
/// 1440p no count keeps 60 fps (19 ms a picture with 11, 21 with 6). `AW_SW_THREADS`
/// sets it, for measuring (`software_1080p60_speed`).
pub fn worker_threads() -> u32 {
    if let Some(n) = std::env::var("AW_SW_THREADS")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|n| (1..=64).contains(n))
    {
        return n;
    }
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get() as u32);
    (logical / 2).clamp(3, 8)
}

impl SwEncoder {
    /// Whether Windows has its software H.264 encoder (Windows N editions need the Media
    /// Feature Pack). Needs COM on the calling thread.
    pub fn available() -> bool {
        unsafe {
            CoCreateInstance::<_, IMFTransform>(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER)
        }
        .is_ok()
    }

    /// `gpu` is the device the NV12 textures will come from. Needs COM and Media
    /// Foundation on the calling thread.
    pub fn new(gpu: &EncoderDevice, cfg: &EncoderConfig) -> Result<Self> {
        let name = SOFTWARE_NAME.to_string();
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER).context(
                    "Windows' H.264 encoder is missing (Windows N editions need the Media Feature Pack)",
                )?;
            // One picture out for each one in, without waiting for more.
            if let Ok(attrs) = transform.GetAttributes() {
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let (input_id, output_id) = stream_ids(&transform);
            // Low latency (without it the first picture comes out after the twelfth goes
            // in), constant bitrate, the keyframe interval and no B-frames, as for hardware.
            let codec = configure_codec(&transform, cfg);
            // A small buffer, a peak at the bitrate and the coarsest quantizer allowed. On
            // screens and games it holds its bitrate either way (6.5 Mbit/s for 6); on
            // pictures too detailed to fit (a moving noise pattern) it still runs about
            // 20x over, against under 2x for the NVIDIA encoder: its coarsest quantizer is
            // not coarse enough. These take a little off that.
            if let Some(codec) = &codec {
                let bits = cfg.bitrate_kbps * 1000;
                // It takes no notice of the thread count on its own: it works one slice
                // per thread, so the slice size is what counts.
                let threads = worker_threads();
                let mbs = cfg.width.div_ceil(16) * cfg.height.div_ceil(16);
                let limits: [(&str, windows::core::GUID, VARIANT); 6] = [
                    (
                        "worker threads",
                        CODECAPI_AVEncNumWorkerThreads,
                        VARIANT::from(threads),
                    ),
                    (
                        "slices by macroblocks",
                        CODECAPI_AVEncSliceControlMode,
                        VARIANT::from(0u32),
                    ),
                    (
                        "slice size",
                        CODECAPI_AVEncSliceControlSize,
                        VARIANT::from(mbs.div_ceil(threads)),
                    ),
                    (
                        "buffer",
                        CODECAPI_AVEncCommonBufferSize,
                        VARIANT::from(bits / 2),
                    ),
                    (
                        "peak bitrate",
                        CODECAPI_AVEncCommonMaxBitRate,
                        VARIANT::from(bits),
                    ),
                    (
                        "coarsest quantizer",
                        CODECAPI_AVEncVideoMaxQP,
                        VARIANT::from(51u32),
                    ),
                ];
                for (label, api, value) in &limits {
                    if let Err(e) = codec.SetValue(api, value) {
                        eprintln!("note: software encoder ignored '{label}': {}", e.message());
                    }
                }
            }
            set_output_type(&transform, output_id, cfg, &name)?;

            let input_type = find_input_type(&transform, input_id, &MFVideoFormat_NV12)
                .context("Windows' H.264 encoder does not take NV12")?;
            input_type.SetUINT64(&MF_MT_FRAME_SIZE, pack(cfg.width, cfg.height))?;
            input_type.SetUINT64(&MF_MT_FRAME_RATE, pack(cfg.fps, 1))?;
            input_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, cfg.width)?;
            transform
                .SetInputType(input_id, &input_type, 0)
                .context("Windows' H.264 encoder rejected NV12 input")?;

            let info = transform.GetOutputStreamInfo(output_id)?;
            let provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            // Room for a keyframe at any bitrate: never more than the raw picture.
            let size = info.cbSize.max(cfg.width * cfg.height * 3 / 2).max(1 << 20);
            let output = MFCreateSample()?;
            output.AddBuffer(&MFCreateMemoryBuffer(size)?)?;

            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: cfg.width,
                Height: cfg.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging = Vec::with_capacity(STAGING);
            for _ in 0..STAGING {
                let mut texture = None;
                gpu.device
                    .CreateTexture2D(&staging_desc, None, Some(&mut texture))
                    .context("could not make a texture to read pictures back from the GPU")?;
                staging.push(texture.context("no staging texture")?);
            }
            let context = gpu.device.GetImmediateContext()?;

            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            Ok(Self {
                transform,
                codec,
                input_id,
                output_id,
                provides_samples,
                output,
                width: cfg.width,
                height: cfg.height,
                staging,
                next_staging: 0,
                context,
                copying: VecDeque::new(),
                keyframe_next: false,
                ready: VecDeque::new(),
                parameter_sets: Vec::new(),
                draining: false,
                drained: false,
                drain_reported: false,
                name,
            })
        }
    }

    /// Whether a staging texture is free for the next picture.
    pub fn wants_input(&self) -> bool {
        !self.draining && self.copying.len() < STAGING
    }

    /// Makes the next submitted picture an IDR keyframe. Returns false if the encoder
    /// offers no way to do it.
    pub fn force_keyframe(&mut self) -> bool {
        self.keyframe_next = true;
        self.codec.is_some()
    }

    /// The next encoded picture, or `DrainComplete` once drained, without waiting for the
    /// GPU. Encodes the pictures whose copy is done, which takes a few milliseconds.
    pub fn poll(&mut self) -> Result<Option<EncoderEvent>> {
        if self.ready.is_empty() {
            self.encode_copied(false)?;
        }
        if let Some(frame) = self.ready.pop_front() {
            return Ok(Some(EncoderEvent::Output(frame)));
        }
        if self.drained && !self.drain_reported {
            self.drain_reported = true;
            return Ok(Some(EncoderEvent::DrainComplete));
        }
        Ok(None)
    }

    /// Starts copying one NV12 texture off the GPU; `poll` encodes it once there. Only
    /// call when `wants_input` is true.
    pub fn submit(
        &mut self,
        nv12: &ID3D11Texture2D,
        sample_time: i64,
        duration: i64,
    ) -> Result<()> {
        if !self.wants_input() {
            bail!("the encoder is not ready for a picture");
        }
        let slot = self.next_staging;
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            nv12.GetDesc(&mut desc);
            if desc.Format != DXGI_FORMAT_NV12
                || desc.Width < self.width
                || desc.Height < self.height
            {
                bail!(
                    "the encoder wants {}x{} NV12 pictures, not {}x{} format {}",
                    self.width,
                    self.height,
                    desc.Width,
                    desc.Height,
                    desc.Format.0
                );
            }
            let region = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: self.width,
                bottom: self.height,
                back: 1,
            };
            self.context.CopySubresourceRegion(
                &self.staging[slot],
                0,
                0,
                0,
                0,
                nv12,
                0,
                Some(&region),
            );
            // Start the copy now rather than when the next work is queued.
            self.context.Flush();
        }
        self.next_staging = (slot + 1) % STAGING;
        self.copying.push_back(Copying {
            slot,
            sample_time,
            duration,
            keyframe: std::mem::take(&mut self.keyframe_next),
        });
        // The GPU may be done already.
        self.encode_copied(false)
    }

    /// Encodes the pictures whose copy off the GPU is done, in order; with `wait`, all of
    /// them, waiting for the GPU.
    fn encode_copied(&mut self, wait: bool) -> Result<()> {
        while let Some(&Copying {
            slot,
            sample_time,
            duration,
            keyframe,
        }) = self.copying.front()
        {
            let Some(sample) = self.read_back(slot, wait)? else {
                break;
            };
            self.copying.pop_front();
            if keyframe && let Some(codec) = &self.codec {
                unsafe {
                    let _ = codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
                }
            }
            self.encode(&sample, sample_time, duration)?;
        }
        Ok(())
    }

    fn encode(&mut self, sample: &IMFSample, sample_time: i64, duration: i64) -> Result<()> {
        unsafe {
            sample.SetSampleTime(sample_time)?;
            sample.SetSampleDuration(duration)?;
            loop {
                match self.transform.ProcessInput(self.input_id, sample, 0) {
                    Ok(()) => break,
                    // It holds pictures to hand out first.
                    Err(e) if e.code() == MF_E_NOTACCEPTING => {
                        if self.collect()? == 0 {
                            return Err(e).context("Windows' H.264 encoder takes no pictures");
                        }
                    }
                    Err(e) => {
                        return Err(e).context("Windows' H.264 encoder rejected a picture");
                    }
                }
            }
        }
        self.collect()?;
        Ok(())
    }

    /// Encodes whatever the encoder still holds. `DrainComplete` follows the last output.
    pub fn begin_drain(&mut self) -> Result<()> {
        if self.draining {
            return Ok(());
        }
        self.draining = true;
        self.encode_copied(true)?;
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        self.collect()?;
        self.drained = true;
        Ok(())
    }

    /// Drains, discarding the output. Returns whether the encoder finished. The timeout
    /// is there for the same surface as `HwEncoder::finish`: draining here is synchronous.
    pub fn finish(&mut self, _timeout: Duration) -> bool {
        if !self.drained {
            let _ = self.begin_drain();
        }
        self.ready.clear();
        self.drain_reported = true;
        self.drained
    }

    /// The picture in staging texture `slot` as an NV12 memory sample, rows packed, or
    /// None while the GPU has not copied it yet (unless told to `wait`).
    fn read_back(&self, slot: usize, wait: bool) -> Result<Option<IMFSample>> {
        let (w, h) = (self.width as usize, self.height as usize);
        let len = w * h * 3 / 2;
        let staging = &self.staging[slot];
        let flags = if wait {
            0
        } else {
            D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        match unsafe {
            self.context
                .Map(staging, 0, D3D11_MAP_READ, flags, Some(&mut mapped))
        } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
            Err(e) => return Err(e).context("could not read the picture back from the GPU"),
        }
        let copied = (|| -> Result<IMFMediaBuffer> {
            unsafe {
                let buffer = MFCreateMemoryBuffer(len as u32)?;
                let mut dst = null_mut();
                buffer.Lock(&mut dst, None, None)?;
                let src = mapped.pData as *const u8;
                let pitch = mapped.RowPitch as usize;
                // The color plane follows the brightness plane's rows.
                let chroma = src.add(pitch * h);
                for y in 0..h {
                    std::ptr::copy_nonoverlapping(src.add(y * pitch), dst.add(y * w), w);
                }
                for y in 0..h / 2 {
                    std::ptr::copy_nonoverlapping(chroma.add(y * pitch), dst.add(w * h + y * w), w);
                }
                buffer.Unlock()?;
                buffer.SetCurrentLength(len as u32)?;
                Ok(buffer)
            }
        })();
        unsafe { self.context.Unmap(staging, 0) };
        let buffer = copied.context("could not fill the encoder's picture")?;
        unsafe {
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            Ok(Some(sample))
        }
    }

    /// Takes every picture the encoder has ready. Returns how many.
    fn collect(&mut self) -> Result<usize> {
        let mut count = 0;
        loop {
            match self.pull()? {
                Pulled::Frame(frame) => {
                    let frame = self.with_parameter_sets(frame);
                    self.ready.push_back(frame);
                    count += 1;
                }
                Pulled::Changed => {}
                Pulled::NeedMoreInput => return Ok(count),
            }
        }
    }

    fn pull(&mut self) -> Result<Pulled> {
        unsafe {
            let own = if self.provides_samples {
                None
            } else {
                self.output.GetBufferByIndex(0)?.SetCurrentLength(0)?;
                Some(self.output.clone())
            };
            let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: self.output_id,
                pSample: ManuallyDrop::new(own),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let result = self.transform.ProcessOutput(0, &mut buffers, &mut status);
            let sample = ManuallyDrop::take(&mut buffers[0].pSample);
            ManuallyDrop::drop(&mut buffers[0].pEvents);
            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    return Ok(Pulled::NeedMoreInput);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let new_type = self.transform.GetOutputAvailableType(self.output_id, 0)?;
                    self.transform.SetOutputType(self.output_id, &new_type, 0)?;
                    return Ok(Pulled::Changed);
                }
                Err(e) => return Err(e).context("Windows' H.264 encoder failed"),
            }
            let sample = sample.context("the encoder produced no sample")?;
            let sample_time = sample.GetSampleTime().unwrap_or(0);
            let keyframe = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) == 1;
            let data = sample_bytes(&sample)?;
            Ok(Pulled::Frame(EncodedFrame {
                data,
                sample_time,
                keyframe,
            }))
        }
    }

    /// Marks IDR pictures as keyframes and makes sure each starts with the SPS and PPS.
    fn with_parameter_sets(&mut self, mut frame: EncodedFrame) -> EncodedFrame {
        let units: Vec<NalSpan> = nal_spans(&frame.data).collect();
        frame.keyframe |= units.iter().any(|u| u.kind == NAL_IDR);
        let sets = parameter_sets(&frame.data, &units);
        if !sets.is_empty() {
            self.parameter_sets = sets;
            return frame;
        }
        if !frame.keyframe {
            return frame;
        }
        if self.parameter_sets.is_empty() {
            self.parameter_sets = self.sequence_header();
        }
        frame.data = insert_parameter_sets(&frame.data, &units, &self.parameter_sets);
        frame
    }

    /// The SPS and PPS from the output type, where the encoder also puts them.
    fn sequence_header(&self) -> Vec<u8> {
        let blob = unsafe {
            self.transform
                .GetOutputCurrentType(self.output_id)
                .and_then(|t| {
                    let size = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)?;
                    let mut blob = vec![0u8; size as usize];
                    t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut blob, None)?;
                    Ok(blob)
                })
                .unwrap_or_default()
        };
        parameter_sets(&blob, &nal_spans(&blob).collect::<Vec<_>>())
    }
}

impl Drop for SwEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

/// A picture on its way off the GPU.
#[derive(Clone, Copy)]
struct Copying {
    slot: usize,
    sample_time: i64,
    duration: i64,
    keyframe: bool,
}

enum Pulled {
    Frame(EncodedFrame),
    /// The encoder changed its output type; ask again.
    Changed,
    NeedMoreInput,
}

/// The SPS and PPS units in `data`, start codes included; empty unless both are there.
fn parameter_sets(data: &[u8], units: &[NalSpan]) -> Vec<u8> {
    let has = |kind| units.iter().any(|u| u.kind == kind);
    if !has(NAL_SPS) || !has(NAL_PPS) {
        return Vec::new();
    }
    units
        .iter()
        .filter(|u| u.kind == NAL_SPS || u.kind == NAL_PPS)
        .flat_map(|u| data[u.at..u.end].iter().copied())
        .collect()
}

/// `data` with `sets` put in front of its first unit, after an access unit delimiter
/// (which must come first).
fn insert_parameter_sets(data: &[u8], units: &[NalSpan], sets: &[u8]) -> Vec<u8> {
    let at = match units.first() {
        Some(first) if first.kind == NAL_AUD => first.end,
        Some(first) => first.at,
        None => 0,
    };
    let mut out = Vec::with_capacity(data.len() + sets.len());
    out.extend_from_slice(&data[..at]);
    out.extend_from_slice(sets);
    out.extend_from_slice(&data[at..]);
    out
}

#[cfg(test)]
mod tests;
