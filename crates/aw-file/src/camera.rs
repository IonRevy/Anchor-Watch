//! Webcams and other video capture devices as a source, through Media Foundation.
//!
//! [`cameras`] lists them and [`CameraReader`] reads one. Pictures come as BGRA D3D11
//! textures on the caller's device, the same kind screen capture gives: Windows decodes
//! whatever the camera sends (NV12, YUY2, MJPG, H.264...) and its video processor
//! converts it, on the GPU. Only the newest picture is kept, so a slow reader never
//! falls behind.
//!
//! Only cameras Media Foundation knows are listed. On Windows 10 that leaves out virtual
//! cameras that exist only for DirectShow, such as OBS Virtual Camera.

use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use aw_encode::mf::MediaFoundation;
use windows::Win32::Foundation::{
    E_ACCESSDENIED, E_FAIL, ERROR_BUSY, ERROR_DEVICE_IN_USE, ERROR_DEVICE_NOT_CONNECTED,
    ERROR_DEVICE_REMOVED, ERROR_GEN_FAILURE, ERROR_SHARING_VIOLATION,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    ID3D11Device, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{GUID, HRESULT, HSTRING, Interface, PWSTR, Ref, implement};

use crate::video::{VideoFrame, bgra_type, gpu_reader_attributes, gpu_texture};
use crate::{FIRST_VIDEO, select_only, ticks, video_info};

/// A camera that can be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraInfo {
    /// Media Foundation's symbolic link for the device, for [`CameraReader::open`].
    pub id: String,
    /// The name Windows shows for it.
    pub name: String,
}

/// The video capture devices Media Foundation knows. Can be called from any thread.
pub fn cameras() -> Result<Vec<CameraInfo>> {
    let _mf = MediaFoundation::start()?;
    unsafe {
        let attributes = attributes(1)?;
        attributes.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attributes, &mut list, &mut count)
            .context("Windows could not list the cameras")?;
        if list.is_null() {
            return Ok(Vec::new());
        }
        // Each entry is taken out, so it is released, before the list itself is freed.
        let found = std::slice::from_raw_parts_mut(list, count as usize)
            .iter_mut()
            .filter_map(Option::take)
            .filter_map(|device| {
                let id = string(
                    &device,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                )?;
                let name = string(&device, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                    .unwrap_or_else(|| "Camera".into());
                Some(CameraInfo { id, name })
            })
            .collect();
        CoTaskMemFree(Some(list as *const c_void));
        Ok(found)
    }
}

/// Reads one camera. Pictures arrive on Media Foundation's threads and wait here, newest
/// only, until [`CameraReader::newest_frame`] takes them.
pub struct CameraReader {
    reader: IMFSourceReader,
    source: IMFMediaSource,
    _manager: IMFDXGIDeviceManager,
    device: ID3D11Device,
    shared: Arc<Shared>,
    size: (u32, u32),
    /// Bytes from one row of an in-memory picture to the next; negative if its rows run
    /// bottom to top.
    stride: i32,
    /// A read was asked for, so stopping must wait for it.
    reading: bool,
    /// When the first picture was asked for.
    asked: Option<Instant>,
    /// The camera's id and the number its controls are kept under (`controls`); None
    /// for a source that is not a camera.
    known: Option<(String, u64)>,
}

/// How long after it is started a camera is given to send its first picture. A camera
/// that another app holds fails within it; one that is slow to start just sends its
/// pictures later.
const FIRST_PICTURE_WAIT: Duration = Duration::from_secs(3);

const IN_USE: &str = "the camera is in use by another app";
const UNPLUGGED: &str = "the camera was unplugged";
const NOT_ALLOWED: &str =
    "Windows is not letting apps use the camera (Settings > Privacy > Camera)";
const STOPPED: &str = "the camera stopped sending pictures";

impl CameraReader {
    /// Opens the camera `id` (from [`cameras`]) in its best mode at most `max_height`
    /// tall and nearest `fps`, and starts it. Pictures come as BGRA textures on `device`,
    /// which must be multithread protected: Media Foundation uses it from its own threads.
    /// Waits up to a few seconds for the first picture, so a camera another app holds
    /// fails here. Needs Media Foundation started on this thread.
    pub fn open(id: &str, device: &ID3D11Device, max_height: u32, fps: u32) -> Result<Self> {
        let mut camera = Self::begin(id, device, max_height, fps)?;
        camera.first_picture()?;
        Ok(camera)
    }

    /// [`CameraReader::open`] without the wait: the camera is started and its picture
    /// size known ([`CameraReader::size`]), and it warms up (a second or so for most
    /// webcams) while the caller sets up what the pictures go to. Call
    /// [`CameraReader::first_picture`] before relying on it.
    pub fn begin(id: &str, device: &ID3D11Device, max_height: u32, fps: u32) -> Result<Self> {
        let opening = Instant::now();
        let source = unsafe {
            let attributes = attributes(2)?;
            attributes.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
            attributes.SetString(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                &HSTRING::from(id),
            )?;
            MFCreateDeviceSource(&attributes)
        }
        .map_err(|e| {
            anyhow!(known_error(e.code()).unwrap_or("that camera is not connected any more"))
        })?;
        let device_ms = opening.elapsed().as_millis();
        let mut camera = Self::start_source(source, device, max_height, fps)?;
        // Its own settings (brightness, exposure, focus...) can be listed and set from
        // now on, and the ones saved for it are set.
        camera.known = Some((id.to_string(), controls::opened(id, &camera.source)));
        println!(
            "camera: device opened in {device_ms} ms, mode {}x{} set and started in {} ms",
            camera.size.0,
            camera.size.1,
            opening.elapsed().as_millis() - device_ms
        );
        Ok(camera)
    }

    /// Opens any Media Foundation source the way [`CameraReader::open`] opens a camera.
    /// Tests use it with a video file, since a camera may not be there.
    #[cfg(test)]
    pub(crate) fn from_source(
        source: IMFMediaSource,
        device: &ID3D11Device,
        max_height: u32,
        fps: u32,
    ) -> Result<Self> {
        let mut camera = Self::start_source(source, device, max_height, fps)?;
        camera.first_picture()?;
        Ok(camera)
    }

    fn start_source(
        source: IMFMediaSource,
        device: &ID3D11Device,
        max_height: u32,
        fps: u32,
    ) -> Result<Self> {
        let shared = Arc::new(Shared::default());
        let callback: IMFSourceReaderCallback = Callback {
            shared: shared.clone(),
        }
        .into();
        let created = gpu_reader_attributes(device, 2).and_then(|(attributes, manager)| unsafe {
            attributes.SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback)?;
            // No buffering in decoders: a camera picture is wanted now or not at all.
            attributes.SetUINT32(&MF_LOW_LATENCY, 1)?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &attributes)
                .context("Windows cannot read pictures from the camera")?;
            Ok((reader, manager))
        });
        let (reader, manager) = match created {
            Ok(created) => created,
            Err(e) => {
                unsafe {
                    let _ = source.Shutdown();
                }
                return Err(e);
            }
        };
        // From here, dropping `camera` cleans up, whatever fails.
        let mut camera = Self {
            reader,
            source,
            _manager: manager,
            device: device.clone(),
            shared,
            size: (0, 0),
            stride: 0,
            reading: false,
            asked: None,
            known: None,
        };
        camera.choose_mode(max_height, fps)?;
        camera.start()?;
        Ok(camera)
    }

    /// Waits for the camera's first picture, up to a few seconds from when it was
    /// started. An error when the camera was lost meanwhile (another app holds it); a
    /// camera that is merely slow is not an error, its pictures just come later.
    pub fn first_picture(&mut self) -> Result<()> {
        let asked = self.asked.unwrap_or_else(Instant::now);
        let left = FIRST_PICTURE_WAIT.saturating_sub(asked.elapsed());
        let state = self
            .shared
            .wait(left, |s| s.pictures > 0 || s.lost.is_some());
        if state.pictures == 0
            && let Some(reason) = &state.lost
        {
            bail!("{reason}");
        }
        let came = state.pictures > 0;
        drop(state);
        println!(
            "camera: first picture {} {} ms after it was started",
            if came { "came" } else { "had not come" },
            asked.elapsed().as_millis()
        );
        Ok(())
    }

    /// The size of the pictures.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The newest picture since the last call, or None if none came. Never waits for one.
    /// Once the camera is lost no more come: see [`CameraReader::is_lost`].
    pub fn newest_frame(&mut self) -> Result<Option<VideoFrame>> {
        let (newest, format_changed) = {
            let mut state = self.shared.lock();
            (
                state.newest.take(),
                std::mem::take(&mut state.format_changed),
            )
        };
        // A camera that changes its picture size keeps the last known one if Windows
        // cannot say the new one.
        if format_changed {
            let _ = self.read_format();
        }
        let Some(Mta((sample, time))) = newest else {
            return Ok(None);
        };
        let texture = match gpu_texture(&sample)? {
            Some(on_gpu) => on_gpu,
            // A camera sending BGRA already gets no conversion, so its pictures are in
            // memory: put them on the GPU here.
            None => unsafe {
                let buffer = sample.ConvertToContiguousBuffer()?;
                (upload(&self.device, &buffer, self.size, self.stride)?, 0)
            },
        };
        Ok(Some(VideoFrame::new(time, texture, self.size, sample)))
    }

    /// The camera is gone: unplugged, taken by another app, or it stopped sending. No
    /// pictures come any more; open it again to carry on.
    pub fn is_lost(&self) -> bool {
        self.shared.lock().lost.is_some()
    }

    /// Sets the camera to its best mode for `max_height` and `fps`, with pictures coming
    /// out as BGRA. A mode Windows cannot convert is passed over for the next best.
    fn choose_mode(&mut self, max_height: u32, fps: u32) -> Result<()> {
        select_only(&self.reader, FIRST_VIDEO).context("the camera sends no pictures")?;
        let offered: Vec<(IMFMediaType, Mode)> = (0..)
            .map_while(|i| unsafe { self.reader.GetNativeMediaType(FIRST_VIDEO, i) }.ok())
            .filter_map(|t| {
                let mode = Mode::of(&t)?;
                Some((t, mode))
            })
            .collect();
        let modes: Vec<Mode> = offered.iter().map(|(_, mode)| *mode).collect();
        let mut failure = anyhow!("the camera offers no picture formats");
        for i in rank_modes(&modes, max_height, fps) {
            let trying = Instant::now();
            let tried = self.set_mode(&offered[i].0, modes[i]);
            let Mode {
                width,
                height,
                fps,
                format,
            } = modes[i];
            println!(
                "camera: {width}x{height} at {fps:.0} fps as {format:?} {} in {} ms",
                if tried.is_ok() { "set" } else { "refused" },
                trying.elapsed().as_millis()
            );
            match tried {
                Ok(()) => return Ok(()),
                Err(e) => failure = e,
            }
        }
        Err(failure).context("Windows cannot turn this camera's pictures into ones we can send")
    }

    fn set_mode(&mut self, native: &IMFMediaType, mode: Mode) -> Result<()> {
        unsafe {
            // The camera's own format first, then what we want out of it: the reader puts
            // a decoder and the video processor between the two.
            self.reader.SetCurrentMediaType(FIRST_VIDEO, None, native)?;
            self.reader.SetCurrentMediaType(
                FIRST_VIDEO,
                None,
                &bgra_type((mode.width, mode.height))?,
            )?;
        }
        self.read_format()
    }

    /// Reads the size and row layout of the pictures the reader gives.
    fn read_format(&mut self) -> Result<()> {
        let current = unsafe { self.reader.GetCurrentMediaType(FIRST_VIDEO)? };
        let info = video_info(&current)?;
        self.size = (info.width, info.height);
        self.stride = unsafe { current.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
            .map(|s| s as i32)
            .unwrap_or(info.width as i32 * 4);
        Ok(())
    }

    /// Asks for the first picture; [`CameraReader::first_picture`] waits for it.
    fn start(&mut self) -> Result<()> {
        self.shared.lock().reader = Some(Mta(self.reader.clone()));
        unsafe {
            self.reader
                .ReadSample(FIRST_VIDEO, 0, None, None, None, None)
        }
        .map_err(|e| anyhow!(plain_error(e.code())))?;
        self.reading = true;
        self.asked = Some(Instant::now());
        Ok(())
    }
}

impl Drop for CameraReader {
    fn drop(&mut self) {
        // No more reads. This also ends the reader -> callback -> reader cycle.
        self.shared.lock().reader = None;
        if self.reading
            && unsafe { self.reader.Flush(MF_SOURCE_READER_ALL_STREAMS.0 as u32) }.is_ok()
        {
            // A read still out finishes before the flush does.
            drop(self.shared.wait(Duration::from_secs(1), |s| s.flushed));
        }
        if let Some((id, token)) = &self.known {
            controls::closed(id, *token);
        }
        // Let the camera go now, not whenever Media Foundation lets go of the reader.
        unsafe {
            let _ = self.source.Shutdown();
        }
        self.shared.lock().newest = None;
    }
}

/// What the camera's callback and the reader share.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// For asking for the next picture. Taken away when stopping.
    reader: Option<Mta<IMFSourceReader>>,
    /// The newest picture and its time, not yet taken.
    newest: Option<Mta<(IMFSample, Duration)>>,
    /// Pictures that have arrived, taken or not.
    pictures: u64,
    format_changed: bool,
    /// Set once, with the first reason the camera was lost.
    lost: Option<String>,
    flushed: bool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits up to `timeout` for `done`, and returns the state as it then is.
    fn wait(&self, timeout: Duration, done: impl Fn(&State) -> bool) -> MutexGuard<'_, State> {
        self.changed
            .wait_timeout_while(self.lock(), timeout, |s| !done(s))
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }

    fn lose(&self, reason: String) {
        self.lock().lost.get_or_insert(reason);
        self.changed.notify_all();
    }
}

/// Media Foundation objects are free-threaded, so they may be handed between its work
/// queue threads and ours.
struct Mta<T>(T);
unsafe impl<T> Send for Mta<T> {}

/// Gets the camera's pictures from Media Foundation and asks for the next one each time.
#[implement(IMFSourceReaderCallback)]
struct Callback {
    shared: Arc<Shared>,
}

impl IMFSourceReaderCallback_Impl for Callback_Impl {
    fn OnReadSample(
        &self,
        status: HRESULT,
        _stream: u32,
        flags: u32,
        timestamp: i64,
        sample: Ref<'_, IMFSample>,
    ) -> windows::core::Result<()> {
        let next = {
            let mut state = self.shared.lock();
            if status.is_err() || flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                let code = if status.is_err() { status } else { E_FAIL };
                state.lost.get_or_insert_with(|| plain_error(code));
            } else if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                state.lost.get_or_insert_with(|| STOPPED.into());
            } else if let Some(sample) = sample.as_ref() {
                // An older picture not taken yet is dropped, which hands it back.
                state.newest = Some(Mta((sample.clone(), ticks(timestamp))));
                state.pictures += 1;
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                state.format_changed = true;
            }
            match state.lost {
                None => state.reader.as_ref().map(|r| r.0.clone()),
                Some(_) => None,
            }
        };
        self.shared.changed.notify_all();
        // Asked outside the lock, in case Windows calls back before returning.
        if let Some(reader) = next
            && let Err(e) = unsafe { reader.ReadSample(FIRST_VIDEO, 0, None, None, None, None) }
        {
            self.shared.lose(plain_error(e.code()));
        }
        Ok(())
    }

    fn OnFlush(&self, _stream: u32) -> windows::core::Result<()> {
        self.shared.lock().flushed = true;
        self.shared.changed.notify_all();
        Ok(())
    }

    fn OnEvent(&self, _stream: u32, event: Ref<'_, IMFMediaEvent>) -> windows::core::Result<()> {
        let Some(event) = event.as_ref() else {
            return Ok(());
        };
        let kind = MF_EVENT_TYPE(unsafe { event.GetType() }.unwrap_or(0) as i32);
        let reason = if kind == MEVideoCaptureDeviceRemoved {
            Some(UNPLUGGED.to_string())
        } else if kind == MEVideoCaptureDevicePreempted {
            Some(IN_USE.to_string())
        } else if kind == MEError {
            Some(plain_error(unsafe { event.GetStatus() }.unwrap_or(E_FAIL)))
        } else {
            None
        };
        if let Some(reason) = reason {
            self.shared.lose(reason);
        }
        Ok(())
    }
}

/// What a camera error means, for the errors a person can do something about.
fn known_error(code: HRESULT) -> Option<&'static str> {
    let win32 = |e: windows::Win32::Foundation::WIN32_ERROR| e.to_hresult();
    Some(match code {
        // What drivers say when another app has the camera.
        MF_E_HW_MFT_FAILED_START_STREAMING | MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED => IN_USE,
        c if c == win32(ERROR_SHARING_VIOLATION)
            || c == win32(ERROR_BUSY)
            || c == win32(ERROR_DEVICE_IN_USE) =>
        {
            IN_USE
        }
        E_ACCESSDENIED => NOT_ALLOWED,
        MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED => UNPLUGGED,
        c if c == win32(ERROR_DEVICE_NOT_CONNECTED)
            || c == win32(ERROR_DEVICE_REMOVED)
            || c == win32(ERROR_GEN_FAILURE) =>
        {
            UNPLUGGED
        }
        _ => return None,
    })
}

/// A camera error in plain words.
fn plain_error(code: HRESULT) -> String {
    match known_error(code) {
        Some(known) => known.to_string(),
        None => format!("the camera stopped working ({})", code.message()),
    }
}

/// One way a camera can send pictures.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Mode {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub format: Format,
}

/// How a camera sends its pictures, in the order we prefer them: the less decoding, the
/// sooner and sharper the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Format {
    /// What the video processor reads directly.
    Nv12,
    /// Other uncompressed pictures: YUY2, RGB and the like.
    Raw,
    /// Motion JPEG, decoded on the CPU unless the GPU can.
    Mjpg,
    /// Anything else, such as H.264.
    Other,
}

impl Mode {
    fn of(media_type: &IMFMediaType) -> Option<Self> {
        let subtype = unsafe { media_type.GetGUID(&MF_MT_SUBTYPE) }.ok()?;
        let info = video_info(media_type).ok()?;
        Some(Self {
            width: info.width,
            height: info.height,
            fps: info.fps,
            format: Format::of(&subtype),
        })
    }
}

impl Format {
    fn of(subtype: &GUID) -> Self {
        const RAW: [GUID; 9] = [
            MFVideoFormat_YUY2,
            MFVideoFormat_UYVY,
            MFVideoFormat_YVYU,
            MFVideoFormat_I420,
            MFVideoFormat_IYUV,
            MFVideoFormat_YV12,
            MFVideoFormat_RGB24,
            MFVideoFormat_RGB32,
            MFVideoFormat_ARGB32,
        ];
        if *subtype == MFVideoFormat_NV12 {
            Self::Nv12
        } else if *subtype == MFVideoFormat_MJPG {
            Self::Mjpg
        } else if RAW.contains(subtype) {
            Self::Raw
        } else {
            Self::Other
        }
    }
}

/// The camera's modes, best first, for pictures at most `max_height` tall at `fps`.
///
/// Smoothness comes before sharpness. Of the modes that fit, those that reach `fps` (or
/// come within a fifth of the best rate any fitting mode reaches) come first, largest
/// first. Then the other modes that fit, smoothest first. Then the modes that are too
/// tall, smallest first. Ties go to the frame rate nearest `fps`, then to the format that
/// needs the least decoding.
pub(crate) fn rank_modes(modes: &[Mode], max_height: u32, fps: u32) -> Vec<usize> {
    let wanted = fps.max(1) as f64;
    let fits = |m: &Mode| m.height <= max_height;
    let reachable = modes
        .iter()
        .filter(|m| fits(m))
        .map(|m| m.fps)
        .fold(0.0, f64::max)
        .min(wanted);
    // 0: fits and smooth, 1: fits, 2: too tall.
    let group = |m: &Mode| match (fits(m), m.fps >= reachable * 0.8) {
        (true, true) => 0,
        (true, false) => 1,
        (false, _) => 2,
    };
    let pixels = |m: &Mode| m.width as u64 * m.height as u64;
    // How far a mode's rate is from the wanted one; too slow counts double.
    let off = |m: &Mode| {
        if m.fps >= wanted {
            m.fps - wanted
        } else {
            2.0 * (wanted - m.fps)
        }
    };
    let mut order: Vec<usize> = (0..modes.len()).collect();
    order.sort_by(|&a, &b| {
        let (a, b) = (&modes[a], &modes[b]);
        group(a)
            .cmp(&group(b))
            .then_with(|| match group(a) {
                0 => pixels(b).cmp(&pixels(a)),
                1 => b.fps.total_cmp(&a.fps).then(pixels(b).cmp(&pixels(a))),
                _ => pixels(a).cmp(&pixels(b)),
            })
            .then(off(a).total_cmp(&off(b)))
            .then(a.format.cmp(&b.format))
    });
    order
}

/// Copies a BGRA picture in memory into a new texture on `device`, top row first.
/// `stride` is used when the buffer cannot say its own row layout.
unsafe fn upload(
    device: &ID3D11Device,
    buffer: &IMFMediaBuffer,
    (width, height): (u32, u32),
    stride: i32,
) -> Result<ID3D11Texture2D> {
    let row = width as usize * 4;
    let rows = height as usize;
    let mut pixels = Vec::with_capacity(row * rows);
    let copy_rows = |first: *const u8, pitch: i32, pixels: &mut Vec<u8>| {
        for y in 0..rows {
            let start = unsafe { first.offset(y as isize * pitch as isize) };
            pixels.extend_from_slice(unsafe { std::slice::from_raw_parts(start, row) });
        }
    };
    unsafe {
        if let Ok(two_d) = buffer.cast::<IMF2DBuffer>() {
            let mut first = std::ptr::null_mut();
            let mut pitch = 0i32;
            two_d.Lock2D(&mut first, &mut pitch)?;
            if (pitch.unsigned_abs() as usize) >= row {
                copy_rows(first, pitch, &mut pixels);
            }
            two_d.Unlock2D()?;
        } else {
            let mut start = std::ptr::null_mut();
            let mut length = 0u32;
            buffer.Lock(&mut start, None, Some(&mut length))?;
            let pitch = stride.unsigned_abs() as usize;
            if pitch >= row && rows > 0 && length as usize >= pitch * (rows - 1) + row {
                // Bottom-up rows: the top row is the last one in memory.
                let first = if stride < 0 {
                    start.add(pitch * (rows - 1))
                } else {
                    start
                };
                copy_rows(first, stride, &mut pixels);
            }
            buffer.Unlock()?;
        }
    }
    if pixels.len() != row * rows || pixels.is_empty() {
        bail!("the camera sent a picture of the wrong size");
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr() as *const c_void,
        SysMemPitch: row as u32,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, Some(&data), Some(&mut texture)) }
        .context("could not put the camera's picture on the GPU")?;
    texture.context("could not put the camera's picture on the GPU")
}

unsafe fn attributes(count: u32) -> Result<IMFAttributes> {
    let mut attributes = None;
    unsafe { MFCreateAttributes(&mut attributes, count)? };
    attributes.context("no attributes")
}

unsafe fn string(attributes: &IMFAttributes, key: &GUID) -> Option<String> {
    let mut value = PWSTR::null();
    let mut length = 0u32;
    unsafe {
        attributes
            .GetAllocatedString(key, &mut value, &mut length)
            .ok()?;
        let text = value.to_string().ok();
        CoTaskMemFree(Some(value.0 as *const c_void));
        text
    }
}

pub mod controls;

#[cfg(test)]
mod tests;
