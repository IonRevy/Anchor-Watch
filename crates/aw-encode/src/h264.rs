use std::mem::ManuallyDrop;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface, PWSTR};

use crate::mf::{sample_bytes, stream_ids};
pub use crate::program::{ProgramEncoder, ProgramSpec};
pub use crate::software::{SOFTWARE_NAME, SwEncoder};

/// The GPU the encoder runs on. It must be the device the NV12 textures live on.
pub struct EncoderDevice<'a> {
    pub device: &'a ID3D11Device,
    pub adapter_luid: LUID,
    pub adapter_name: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum H264Profile {
    /// Constrained Baseline: what every WebRTC peer can decode.
    ConstrainedBaseline,
    Main,
    High,
}

impl H264Profile {
    fn media_foundation(self) -> u32 {
        match self {
            H264Profile::ConstrainedBaseline => eAVEncH264VProfile_ConstrainedBase.0 as u32,
            H264Profile::Main => eAVEncH264VProfile_Main.0 as u32,
            H264Profile::High => eAVEncH264VProfile_High.0 as u32,
        }
    }
}

#[derive(Clone, Copy)]
pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub profile: H264Profile,
    pub keyframe_interval_s: u32,
    pub tuning: Tuning,
}

/// How the encoder spends its bits.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RateControl {
    /// The same bitrate all the time: what viewers' connections and most services want.
    #[default]
    Cbr,
    /// Up to `peak_kbps` where the picture needs it, less where it does not.
    Vbr { peak_kbps: u32 },
    /// A steady look rather than a steady bitrate: `quality` from 1 (smallest) to 100.
    Quality { quality: u32 },
}

/// What a stream is encoded as. The app's own encoders make H.264; HEVC is made only by
/// a plugin's encoder (role `video.hevc-encoder`), for shares and the Studio's recordings.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Codec {
    #[default]
    H264,
    Hevc,
}

/// The settings beside size, rate and bitrate. Each is a hint the driver may ignore.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tuning {
    pub codec: Codec,
    pub rate_control: RateControl,
    /// 0 is fastest, 100 the best pictures; None leaves the encoder's own choice.
    pub quality_vs_speed: Option<u32>,
    /// The pictures are watched as they are made: whatever makes for the least delay,
    /// over how they look.
    pub least_delay: bool,
    /// Each picture is looked over once before it is encoded. Only an encoder that has
    /// such a pass makes it (a plugin's; Windows' own do not).
    pub two_pass: bool,
    /// How many earlier pictures a picture may be made from; None leaves the encoder's
    /// own choice.
    pub max_references: Option<u32>,
    /// The H.264 profile asked for; an encoder that refuses it is given another.
    pub profile: H264Profile,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            codec: Codec::H264,
            rate_control: RateControl::Cbr,
            quality_vs_speed: None,
            least_delay: false,
            two_pass: false,
            max_references: None,
            // WebCodecs decodes High from either encoder, and services take it.
            profile: H264Profile::High,
        }
    }
}

impl Tuning {
    /// For pictures watched as they are made (a share in a call, a game share, the
    /// Studio's preview): the encoder's fastest setting and one reference picture. On
    /// the test PC's NVENC at 1080p60 that took the card's encoder from 20% to under 16%
    /// (`examples/encode_cost`); the encoder's own choice of speed sits near the fast end
    /// already, and its best-pictures end costs 37%.
    pub fn live() -> Self {
        Self {
            quality_vs_speed: Some(0),
            least_delay: true,
            max_references: Some(1),
            ..Self::default()
        }
    }
}

pub struct EncodedFrame {
    /// Annex-B bytes for one picture, start codes included.
    pub data: Vec<u8>,
    /// The sample time we submitted the picture with.
    pub sample_time: i64,
    pub keyframe: bool,
}

pub enum EncoderEvent {
    NeedInput,
    Output(EncodedFrame),
    DrainComplete,
    Other,
}

/// A graphics card to look for encoders on (`aw_capture::gpu::adapters` lists them).
#[derive(Clone, Debug)]
pub struct EncoderAdapter {
    pub luid: LUID,
    pub name: String,
    /// PCI vendor ID: 0x10DE NVIDIA, 0x1002 AMD, 0x8086 Intel.
    pub vendor_id: u32,
}

/// One H.264 encoder this PC has.
#[derive(Clone, Debug)]
pub struct EncoderInfo {
    pub name: String,
    /// The card it runs on; None for the software encoder, which runs on the processor.
    pub adapter: Option<EncoderAdapter>,
    /// Its place among its card's encoders, as `HwEncoder::new` takes it.
    pub index: usize,
}

impl EncoderInfo {
    pub fn hardware(&self) -> bool {
        self.adapter.is_some()
    }
}

/// Every H.264 encoder: the hardware ones on each card in the order given (best first on
/// each), then Windows' software encoder if it is there. Needs COM on the calling thread.
pub fn list_encoders(adapters: &[EncoderAdapter]) -> Vec<EncoderInfo> {
    let mut found = Vec::new();
    for adapter in adapters {
        // A card whose encoders cannot be listed has none we could use.
        for (index, name) in HwEncoder::list(adapter.luid)
            .unwrap_or_default()
            .into_iter()
            .enumerate()
        {
            found.push(EncoderInfo {
                name,
                adapter: Some(adapter.clone()),
                index,
            });
        }
    }
    if SwEncoder::available() {
        found.push(EncoderInfo {
            name: SOFTWARE_NAME.into(),
            adapter: None,
            index: 0,
        });
    }
    found
}

/// The encoder a pipeline runs: a hardware one, a plugin's program or Windows' software
/// one, driven the same way.
pub enum Encoder {
    Hardware(HwEncoder),
    /// A plugin's encoder program, on the graphics card as a hardware one is.
    Program(ProgramEncoder),
    Software(SwEncoder),
}

impl Encoder {
    pub fn name(&self) -> &str {
        match self {
            Encoder::Hardware(e) => &e.name,
            Encoder::Program(e) => &e.name,
            Encoder::Software(e) => &e.name,
        }
    }

    pub fn is_hardware(&self) -> bool {
        matches!(self, Encoder::Hardware(_) | Encoder::Program(_))
    }

    pub fn wants_input(&self) -> bool {
        match self {
            Encoder::Hardware(e) => e.wants_input(),
            Encoder::Program(e) => e.wants_input(),
            Encoder::Software(e) => e.wants_input(),
        }
    }

    /// Makes the next submitted frame an IDR keyframe. Returns false if the encoder
    /// offers no way to do it.
    pub fn force_keyframe(&mut self) -> bool {
        match self {
            Encoder::Hardware(e) => e.force_keyframe(),
            Encoder::Program(e) => e.force_keyframe(),
            Encoder::Software(e) => e.force_keyframe(),
        }
    }

    /// Returns the next encoder event without blocking, or `None` if there is none.
    pub fn poll(&mut self) -> Result<Option<EncoderEvent>> {
        match self {
            Encoder::Hardware(e) => e.poll(),
            Encoder::Program(e) => match e.poll() {
                Err(stopped) => self.give_way(stopped).map(|()| None),
                event => event,
            },
            Encoder::Software(e) => e.poll(),
        }
    }

    /// Queues one NV12 texture for encoding. Only call when `wants_input` is true.
    pub fn submit(
        &mut self,
        nv12: &ID3D11Texture2D,
        sample_time: i64,
        duration: i64,
    ) -> Result<()> {
        match self {
            Encoder::Hardware(e) => e.submit(nv12, sample_time, duration),
            // A picture the program did not take is left out: the encoder in its
            // place starts with a keyframe of the next one.
            Encoder::Program(e) => match e.submit(nv12, sample_time, duration) {
                Err(stopped) => self.give_way(stopped),
                done => done,
            },
            Encoder::Software(e) => e.submit(nv12, sample_time, duration),
        }
    }

    /// Asks the encoder to flush everything it holds. `DrainComplete` follows the last output.
    pub fn begin_drain(&mut self) -> Result<()> {
        match self {
            Encoder::Hardware(e) => e.begin_drain(),
            Encoder::Program(e) => e.begin_drain(),
            Encoder::Software(e) => e.begin_drain(),
        }
    }

    /// See `HwEncoder::finish`, and its shutdown order, which holds for both.
    pub fn finish(&mut self, timeout: Duration) -> bool {
        match self {
            Encoder::Hardware(e) => e.finish(timeout),
            Encoder::Program(e) => e.finish(timeout),
            Encoder::Software(e) => e.finish(timeout),
        }
    }

    /// A plugin's program stopped mid-stream: the encoder it was given to fall back on
    /// takes its place, so the stream goes on (its next picture a keyframe). With none
    /// to fall back on, the error stands.
    fn give_way(&mut self, stopped: anyhow::Error) -> Result<()> {
        let Encoder::Program(e) = self else {
            return Err(stopped);
        };
        let Some(fallback) = e.fallback.take() else {
            return Err(stopped);
        };
        let other = fallback(&format!("{stopped:#}")).with_context(|| format!("{stopped:#}, and no other encoder would start"))?;
        eprintln!("note: {stopped:#}; {} encodes in its place", other.name());
        *self = other;
        Ok(())
    }

    /// What to do while waiting for a picture to come out: sleep a millisecond (the
    /// pipeline has Windows' timer at that), then look again. Looking again at once
    /// instead, as was done for a hardware encoder, kept a thread spinning for the 4 to
    /// 8 ms of every 16 that a picture is in the encoder: a third of a processor core for
    /// each stream (measured 2026-11-14), to have its pictures half a millisecond sooner.
    pub fn pause(&self) {
        std::thread::sleep(Duration::from_millis(1));
    }
}

impl From<HwEncoder> for Encoder {
    fn from(e: HwEncoder) -> Self {
        Encoder::Hardware(e)
    }
}

impl From<ProgramEncoder> for Encoder {
    fn from(e: ProgramEncoder) -> Self {
        Encoder::Program(e)
    }
}

impl From<SwEncoder> for Encoder {
    fn from(e: SwEncoder) -> Self {
        Encoder::Software(e)
    }
}

/// A hardware H.264 encoder MFT (NVENC, AMD AMF or Intel Quick Sync behind the
/// Media Foundation interface), fed with D3D11 NV12 textures.
///
/// Hardware MFTs are asynchronous: they raise `NeedInput` and `HaveOutput` events
/// instead of answering `ProcessInput`/`ProcessOutput` synchronously.
pub struct HwEncoder {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    _device_manager: IMFDXGIDeviceManager,
    input_id: u32,
    output_id: u32,
    provides_samples: bool,
    output_buffer_size: u32,
    /// How many `NeedInput` events we have not answered yet.
    input_credits: u32,
    /// Runtime controls (forcing keyframes). Some encoders have none.
    codec: Option<ICodecAPI>,
    /// Set once the encoder has reported `DrainComplete`.
    drained: bool,
    pub name: String,
    /// The activation object that created the encoder. Hardware MFTs must be shut down
    /// through it (`ShutdownObject`); releasing them without that crashed on teardown.
    /// Declared last so it is released last.
    activate: IMFActivate,
}

impl HwEncoder {
    /// Friendly names of the hardware H.264 encoders on the given GPU, in preference order.
    pub fn list(adapter_luid: LUID) -> Result<Vec<String>> {
        Ok(enumerate(adapter_luid)?.iter().map(friendly_name).collect())
    }

    pub fn new(gpu: &EncoderDevice, cfg: &EncoderConfig, index: usize) -> Result<Self> {
        let candidates = enumerate(gpu.adapter_luid)?;
        if candidates.is_empty() {
            bail!(
                "no hardware H.264 encoder found on {}. Update the GPU driver and check that hardware encoding is enabled.",
                gpu.adapter_name
            );
        }
        let available = candidates.len();
        let activate = candidates.into_iter().nth(index).with_context(|| {
            format!("there is no hardware encoder number {index}: {available} available")
        })?;
        let name = friendly_name(&activate);

        unsafe {
            let transform: IMFTransform = activate
                .ActivateObject()
                .with_context(|| format!("could not start {name}"))?;

            let attrs = transform.GetAttributes()?;
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 1 {
                bail!(
                    "{name} is not a hardware encoder this app can drive (it is not asynchronous)"
                );
            }
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 1 {
                bail!(
                    "{name} does not accept D3D11 textures, so frames would have to be copied to system memory"
                );
            }

            let mut reset_token = 0u32;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut reset_token, &mut manager)?;
            let manager = manager.context("no DXGI device manager")?;
            manager.ResetDevice(gpu.device, reset_token)?;
            transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .with_context(|| format!("{name} rejected our D3D11 device"))?;

            let (input_id, output_id) = stream_ids(&transform);

            let codec = configure_codec(&transform, cfg);

            // Encoders want the output type before the input type.
            set_output_type(&transform, output_id, cfg, &name)?;

            let input_type = find_input_type(&transform, input_id, &MFVideoFormat_NV12)
                .with_context(|| format!("{name} does not accept NV12 input"))?;
            input_type.SetUINT64(&MF_MT_FRAME_SIZE, pack(cfg.width, cfg.height))?;
            input_type.SetUINT64(&MF_MT_FRAME_RATE, pack(cfg.fps, 1))?;
            transform
                .SetInputType(input_id, &input_type, 0)
                .with_context(|| format!("{name} rejected NV12 input"))?;

            let info = transform.GetOutputStreamInfo(output_id)?;
            let provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;

            // Nothing is queued yet, so an encoder that refuses the flush loses nothing.
            let _ = transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            let events: IMFMediaEventGenerator = transform.cast()?;
            Ok(Self {
                transform,
                events,
                _device_manager: manager,
                input_id,
                output_id,
                provides_samples,
                output_buffer_size: info.cbSize.max(1 << 20),
                input_credits: 0,
                codec,
                drained: false,
                name,
                activate,
            })
        }
    }

    pub fn wants_input(&self) -> bool {
        self.input_credits > 0
    }

    /// Makes the next submitted frame an IDR keyframe, e.g. when a viewer joins or
    /// reports picture loss. Returns false if the encoder offers no way to do it.
    pub fn force_keyframe(&self) -> bool {
        match &self.codec {
            Some(codec) => unsafe {
                codec
                    .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32))
                    .is_ok()
            },
            None => false,
        }
    }

    /// Returns the next encoder event without blocking, or `None` if there is none.
    pub fn poll(&mut self) -> Result<Option<EncoderEvent>> {
        let event = match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
            Ok(event) => event,
            Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(None),
            Err(e) => return Err(e).context("reading encoder events failed"),
        };
        let kind = unsafe { event.GetType()? };
        unsafe { event.GetStatus()? }
            .ok()
            .with_context(|| format!("{} reported an error (event {kind})", self.name))?;

        Ok(Some(if kind == METransformNeedInput.0 as u32 {
            self.input_credits += 1;
            EncoderEvent::NeedInput
        } else if kind == METransformHaveOutput.0 as u32 {
            match self.take_output()? {
                Some(frame) => EncoderEvent::Output(frame),
                None => EncoderEvent::Other,
            }
        } else if kind == METransformDrainComplete.0 as u32 {
            self.drained = true;
            EncoderEvent::DrainComplete
        } else {
            EncoderEvent::Other
        }))
    }

    /// Queues one NV12 texture for encoding. Only call when `wants_input` is true.
    pub fn submit(
        &mut self,
        nv12: &ID3D11Texture2D,
        sample_time: i64,
        duration: i64,
    ) -> Result<()> {
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, nv12, 0, false)?;
            let length = buffer.cast::<IMF2DBuffer>()?.GetContiguousLength()?;
            buffer.SetCurrentLength(length)?;

            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(sample_time)?;
            sample.SetSampleDuration(duration)?;
            self.transform
                .ProcessInput(self.input_id, &sample, 0)
                .context("encoder rejected a frame")?;
        }
        self.input_credits -= 1;
        Ok(())
    }

    /// Asks the encoder to flush everything it holds. `DrainComplete` follows the last output.
    pub fn begin_drain(&mut self) -> Result<()> {
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        Ok(())
    }

    fn take_output(&mut self) -> Result<Option<EncodedFrame>> {
        unsafe {
            let own_sample = if self.provides_samples {
                None
            } else {
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(self.output_buffer_size)?)?;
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
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let new_type = self.transform.GetOutputAvailableType(self.output_id, 0)?;
                    self.transform.SetOutputType(self.output_id, &new_type, 0)?;
                    return Ok(None);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) => return Err(e).context("encoder failed to produce output"),
            }

            let sample = sample.context("encoder produced no sample")?;
            let sample_time = sample.GetSampleTime().unwrap_or(0);
            let keyframe = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) == 1;

            let data = sample_bytes(&sample)?;

            Ok(Some(EncodedFrame {
                data,
                sample_time,
                keyframe,
            }))
        }
    }
}

impl HwEncoder {
    /// Lets the encoder finish every frame it holds, discarding the output, and waits up
    /// to `timeout` for it to confirm. Returns whether it confirmed.
    ///
    /// Shutdown order (getting this wrong crashes now and then):
    /// call `finish`, then release whatever produced the input textures (the
    /// `Nv12Converter`), then drop the encoder, then the D3D device.
    pub fn finish(&mut self, timeout: Duration) -> bool {
        if !self.drained && self.begin_drain().is_ok() {
            let deadline = Instant::now() + timeout;
            while !self.drained && Instant::now() < deadline {
                match self.poll() {
                    Ok(Some(_)) => {}
                    Ok(None) => std::thread::sleep(Duration::from_millis(1)),
                    Err(_) => break,
                }
            }
        }
        self.drained
    }
}

impl Drop for HwEncoder {
    fn drop(&mut self) {
        // Hardware encoders are asynchronous: never tear one down mid-frame.
        self.finish(Duration::from_millis(500));
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            // Detach our D3D device so the encoder stops using it.
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
            let _ = self.activate.ShutdownObject();
        }
    }
}

/// Hardware H.264 encoders that run on the adapter with this LUID, best first.
fn enumerate(adapter: LUID) -> Result<Vec<IMFActivate>> {
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut luid = [0u8; 8];
    luid[..4].copy_from_slice(&adapter.LowPart.to_le_bytes());
    luid[4..].copy_from_slice(&adapter.HighPart.to_le_bytes());

    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.context("no attribute store")?;
        attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid)?;

        let mut list: *mut Option<IMFActivate> = null_mut();
        let mut count = 0u32;
        MFTEnum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
            None,
            Some(&output as *const _),
            &attrs,
            &mut list,
            &mut count,
        )
        .context("enumerating hardware encoders failed")?;

        let mut found = Vec::new();
        if !list.is_null() {
            for slot in std::slice::from_raw_parts_mut(list, count as usize) {
                if let Some(activate) = slot.take() {
                    found.push(activate);
                }
            }
            CoTaskMemFree(Some(list as *const _));
        }
        Ok(found)
    }
}

fn friendly_name(activate: &IMFActivate) -> String {
    unsafe {
        let mut name = PWSTR::null();
        let mut len = 0u32;
        if activate
            .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name, &mut len)
            .is_err()
        {
            return "unnamed encoder".into();
        }
        let text = name.to_string().unwrap_or_default();
        CoTaskMemFree(Some(name.0 as *const _));
        text
    }
}

/// Sets the H.264 output type in `cfg.profile`, or, if the encoder refuses that one, in
/// another it takes (WebCodecs decodes them all). Returns the profile set.
pub(crate) fn set_output_type(
    transform: &IMFTransform,
    output_id: u32,
    cfg: &EncoderConfig,
    name: &str,
) -> Result<H264Profile> {
    let mut profiles = vec![cfg.profile];
    for other in [H264Profile::Main, H264Profile::ConstrainedBaseline] {
        if !profiles.contains(&other) {
            profiles.push(other);
        }
    }
    let mut refused = None;
    for profile in profiles {
        let result = unsafe {
            let output_type = MFCreateMediaType()?;
            output_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            output_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            output_type.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate_kbps * 1000)?;
            output_type.SetUINT64(&MF_MT_FRAME_SIZE, pack(cfg.width, cfg.height))?;
            output_type.SetUINT64(&MF_MT_FRAME_RATE, pack(cfg.fps, 1))?;
            output_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            output_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            output_type.SetUINT32(&MF_MT_MPEG2_PROFILE, profile.media_foundation())?;
            transform.SetOutputType(output_id, &output_type, 0)
        };
        match result {
            Ok(()) => {
                if profile != cfg.profile {
                    eprintln!(
                        "note: {name} refused H.264 {:?}; using {profile:?}",
                        cfg.profile
                    );
                }
                return Ok(profile);
            }
            Err(e) => {
                refused.get_or_insert(e);
            }
        }
    }
    Err(refused.expect("at least one profile was tried")).with_context(|| {
        format!(
            "{name} rejected H.264 {:?} {}x{} @ {} fps",
            cfg.profile, cfg.width, cfg.height, cfg.fps
        )
    })
}

pub(crate) fn find_input_type(
    transform: &IMFTransform,
    input_id: u32,
    subtype: &GUID,
) -> Option<IMFMediaType> {
    (0u32..)
        .map_while(|i| unsafe { transform.GetInputAvailableType(input_id, i) }.ok())
        .find(|t| unsafe { t.GetGUID(&MF_MT_SUBTYPE) }.ok().as_ref() == Some(subtype))
}

/// Low-latency settings. Each is a hint: drivers may ignore some, which is reported but not fatal.
pub(crate) fn configure_codec(transform: &IMFTransform, cfg: &EncoderConfig) -> Option<ICodecAPI> {
    let Ok(codec) = transform.cast::<ICodecAPI>() else {
        eprintln!("note: encoder has no ICodecAPI; using its default rate control");
        return None;
    };
    let mode = match cfg.tuning.rate_control {
        RateControl::Cbr => eAVEncCommonRateControlMode_CBR,
        RateControl::Vbr { .. } => eAVEncCommonRateControlMode_PeakConstrainedVBR,
        RateControl::Quality { .. } => eAVEncCommonRateControlMode_Quality,
    };
    let mut settings: Vec<(&str, GUID, VARIANT)> = vec![
        (
            "low latency mode",
            CODECAPI_AVLowLatencyMode,
            VARIANT::from(true),
        ),
        (
            "rate control",
            CODECAPI_AVEncCommonRateControlMode,
            VARIANT::from(mode.0 as u32),
        ),
        (
            "keyframe interval",
            CODECAPI_AVEncMPVGOPSize,
            VARIANT::from(cfg.fps * cfg.keyframe_interval_s.max(1)),
        ),
        (
            "no B-frames",
            CODECAPI_AVEncMPVDefaultBPictureCount,
            VARIANT::from(0u32),
        ),
    ];
    match cfg.tuning.rate_control {
        RateControl::Cbr => settings.push((
            "bitrate",
            CODECAPI_AVEncCommonMeanBitRate,
            VARIANT::from(cfg.bitrate_kbps * 1000),
        )),
        RateControl::Vbr { peak_kbps } => {
            settings.push((
                "bitrate",
                CODECAPI_AVEncCommonMeanBitRate,
                VARIANT::from(cfg.bitrate_kbps * 1000),
            ));
            settings.push((
                "peak bitrate",
                CODECAPI_AVEncCommonMaxBitRate,
                VARIANT::from(peak_kbps.max(cfg.bitrate_kbps) * 1000),
            ));
        }
        RateControl::Quality { quality } => settings.push((
            "quality",
            CODECAPI_AVEncCommonQuality,
            VARIANT::from(quality.clamp(1, 100)),
        )),
    }
    if let Some(q) = cfg.tuning.quality_vs_speed {
        settings.push((
            "quality vs speed",
            CODECAPI_AVEncCommonQualityVsSpeed,
            VARIANT::from(q.min(100)),
        ));
    }
    if let Some(n) = cfg.tuning.max_references {
        settings.push((
            "reference pictures",
            CODECAPI_AVEncVideoMaxNumRefFrame,
            VARIANT::from(n.clamp(1, 16)),
        ));
    }
    for (label, api, value) in &settings {
        if let Err(e) = unsafe { codec.SetValue(api, value) } {
            eprintln!("note: encoder ignored '{label}': {}", e.message());
        }
    }
    Some(codec)
}

pub(crate) fn pack(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | low as u64
}
