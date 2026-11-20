//! WASAPI audio capture: whole-device loopback, per-process loopback (include or
//! exclude a process tree) and recording devices, always delivered as 48 kHz stereo f32
//! in ~10 ms packets.
//!
//! Measured on Windows 10 19045: include and exclude are bit-exact, exclusion leaks
//! nothing, and process loopback runs ~31-41 ms behind device loopback.

use std::mem::ManuallyDrop;
use std::ptr::null_mut;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, DEVICE_STATE_ACTIVE, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    PROCESS_LOOPBACK_MODE, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, HSTRING, Interface, PCWSTR, Ref, implement};

use crate::clock::Clock;
use crate::com::Com;

pub const RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The target process and its children.
    IncludeTree(u32),
    /// Everything on the system except the target process and its children.
    ExcludeTree(u32),
    /// Classic loopback of the default output device: the full mix.
    WholeDevice,
    /// The default recording device (the microphone Windows is set to use).
    DefaultMicrophone,
    /// One recording device, by its Windows endpoint id (see [`input_devices`]).
    Input(String),
    /// A program on this PC that sends its own sound on a named pipe (`\\.\pipe\<name>`):
    /// interleaved stereo f32, little-endian, at 48 kHz, and nothing else.
    Pipe(String),
    /// Everything the PC plays except Anchor Watch (`own` is its process) and the apps
    /// named (their executables, in lower case and in order). Windows leaves only one
    /// process tree out of a capture, so this is no capture of its own: whoever wants it
    /// captures each app that plays ([`crate::processes::playing_trees`]) and mixes them.
    AllBut { own: u32, apps: Vec<String> },
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self {
            Source::IncludeTree(_) => "include app",
            Source::ExcludeTree(_) => "exclude app",
            Source::WholeDevice => "whole device",
            Source::DefaultMicrophone => "microphone",
            Source::Input(_) => "input",
            Source::Pipe(_) => "app's own sound",
            Source::AllBut { .. } => "desktop without some apps",
        }
    }

    fn is_loopback(&self) -> bool {
        !matches!(self, Source::DefaultMicrophone | Source::Input(_) | Source::Pipe(_) | Source::AllBut { .. })
    }
}

/// One packet of captured audio.
#[derive(Clone)]
pub struct AudioPacket {
    /// Interleaved stereo f32 at 48 kHz. Zeros if the packet was flagged silent.
    pub samples: Vec<f32>,
    /// WASAPI's timestamp for the first sample, in performance-counter 100 ns ticks
    /// (0 if Windows gave none).
    pub qpc: i64,
    /// When we received the packet, same clock.
    pub received: i64,
    pub silent: bool,
    pub discontinuity: bool,
}

impl AudioPacket {
    pub fn frames(&self) -> usize {
        self.samples.len() / CHANNELS as usize
    }
}

/// Captures `source` on the calling thread, handing each packet to `on_packet`, until
/// `should_stop` returns true (checked at least every 100 ms). Sets up its own COM apartment.
pub fn capture_stream(
    source: Source,
    buffer_ms: u32,
    should_stop: impl Fn() -> bool,
    on_packet: impl FnMut(AudioPacket),
) -> Result<()> {
    let label = source.label();
    if let Source::Pipe(name) = &source {
        return pipe_stream(name, should_stop, on_packet).with_context(|| format!("{label} capture failed"));
    }
    let _com = Com::init();
    let result = capture_inner(source, buffer_ms as i64 * 10_000, should_stop, on_packet);
    result.with_context(|| format!("{label} capture failed"))
}

/// A program's own sound from its pipe, as packets of what came (whole frames). The
/// program should send all the time, silence included, but nothing here counts on it: a
/// read that waits is given up when `should_stop` says so (looked at every 100 ms). The
/// pipe closing (the program quit) ends it. What comes is another program's word, so a
/// sample that is no number becomes silence and none is louder than [`PIPE_LOUDEST`].
fn pipe_stream(name: &str, should_stop: impl Fn() -> bool, mut on_packet: impl FnMut(AudioPacket)) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_NOT_CONNECTED, WAIT_OBJECT_0};
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, ReadFile, SECURITY_IDENTIFICATION};
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
        return Err(anyhow!("{name:?} is not a pipe's name"));
    }
    // The program at the other end may know who reads, never act as them.
    let pipe = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OVERLAPPED.0)
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(format!(r"\\.\pipe\{name}"))
        .with_context(|| format!("the program's sound pipe {name} is not open"))?;
    let handle = HANDLE(pipe.as_raw_handle());
    struct Event(HANDLE);
    impl Drop for Event {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let event = Event(unsafe { CreateEventW(None, true, false, None) }.context("an event for the program's sound")?);
    let closed = |e: &windows::core::Error| e.code() == ERROR_BROKEN_PIPE.to_hresult() || e.code() == ERROR_PIPE_NOT_CONNECTED.to_hresult();
    let clock = Clock::new();
    let frame = 4 * CHANNELS as usize;
    let mut buf = vec![0u8; 64 * 1024];
    let mut left: Vec<u8> = Vec::new();
    while !should_stop() {
        let mut waiting = OVERLAPPED { hEvent: event.0, ..Default::default() };
        // `buf` and `waiting` stay where they are until the read is over: every way out
        // of this turn of the loop passes GetOverlappedResult first.
        match unsafe { ReadFile(handle, Some(&mut buf), None, Some(&mut waiting)) } {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                let mut stopped = false;
                while unsafe { WaitForSingleObject(event.0, 100) } != WAIT_OBJECT_0 {
                    if should_stop() {
                        stopped = true;
                        unsafe {
                            let _ = CancelIoEx(handle, Some(&waiting));
                        }
                        break;
                    }
                }
                if stopped {
                    let mut n = 0u32;
                    unsafe {
                        let _ = GetOverlappedResult(handle, &waiting, &mut n, true);
                    }
                    return Ok(());
                }
            }
            Err(e) if closed(&e) => return Ok(()),
            Err(e) => return Err(e).context("reading the program's sound"),
        }
        let mut n = 0u32;
        match unsafe { GetOverlappedResult(handle, &waiting, &mut n, true) } {
            Ok(()) => {}
            Err(e) if closed(&e) => return Ok(()),
            Err(e) => return Err(e).context("reading the program's sound"),
        }
        if n == 0 {
            return Ok(());
        }
        left.extend_from_slice(&buf[..n as usize]);
        let whole = left.len() / frame * frame;
        if whole == 0 {
            continue;
        }
        let samples: Vec<f32> = left[..whole]
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .map(|s| if s.is_finite() { s.clamp(-PIPE_LOUDEST, PIPE_LOUDEST) } else { 0.0 })
            .collect();
        left.drain(..whole);
        let silent = samples.iter().all(|s| *s == 0.0);
        on_packet(AudioPacket { samples, qpc: 0, received: clock.now(), silent, discontinuity: false });
    }
    Ok(())
}

/// The loudest sample taken from a program's pipe: full scale with room for the peaks a
/// player's own processing leaves over it.
const PIPE_LOUDEST: f32 = 4.0;

#[cfg(test)]
mod pipe_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Storage::FileSystem::{PIPE_ACCESS_OUTBOUND, WriteFile};
    use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_TYPE_BYTE, PIPE_WAIT};

    /// A pipe a test serves: connects one reader, writes `bytes`, then keeps it open
    /// (saying nothing) until `close` is set.
    fn serve(name: &str, bytes: Vec<u8>, close: std::sync::Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
        let path = HSTRING::from(format!(r"\\.\pipe\{name}"));
        let pipe = unsafe { CreateNamedPipeW(&path, PIPE_ACCESS_OUTBOUND, PIPE_TYPE_BYTE | PIPE_WAIT, 1, 65536, 65536, 0, None) };
        assert!(!pipe.is_invalid());
        let pipe = pipe.0 as usize;
        std::thread::spawn(move || unsafe {
            let pipe = HANDLE(pipe as _);
            let _ = ConnectNamedPipe(pipe, None);
            if !bytes.is_empty() {
                WriteFile(pipe, Some(&bytes), None, None).unwrap();
            }
            while !close.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = CloseHandle(pipe);
        })
    }

    #[test]
    fn a_quiet_pipe_does_not_hold_the_reader() {
        let name = format!("aw-capture-quiet-{}", std::process::id());
        let close = std::sync::Arc::new(AtomicBool::new(false));
        let server = serve(&name, Vec::new(), close.clone());
        let began = std::time::Instant::now();
        let mut packets = 0;
        pipe_stream(&name, || began.elapsed() > Duration::from_millis(300), |_| packets += 1).unwrap();
        assert_eq!(packets, 0);
        assert!(began.elapsed() < Duration::from_secs(2), "stopped while the program said nothing");
        close.store(true, Ordering::Relaxed);
        server.join().unwrap();
    }

    #[test]
    fn samples_come_whole_and_tamed_and_the_close_ends_it() {
        let name = format!("aw-capture-sound-{}", std::process::id());
        let close = std::sync::Arc::new(AtomicBool::new(false));
        let mut bytes = Vec::new();
        for s in [0.25f32, -0.5, f32::NAN, 100.0, f32::NEG_INFINITY, -9.0] {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        // Half a frame more: never handed over.
        bytes.extend_from_slice(&[1, 2, 3]);
        let server = serve(&name, bytes, close.clone());
        let mut got = Vec::new();
        pipe_stream(
            &name,
            || false,
            |p| {
                got.extend(p.samples);
                close.store(true, Ordering::Relaxed);
            },
        )
        .unwrap();
        assert_eq!(got, [0.25, -0.5, 0.0, PIPE_LOUDEST, 0.0, -PIPE_LOUDEST]);
        server.join().unwrap();
    }
}

fn capture_inner(
    source: Source,
    buffer_100ns: i64,
    should_stop: impl Fn() -> bool,
    mut on_packet: impl FnMut(AudioPacket),
) -> Result<()> {
    let clock = Clock::new();
    let make_client = || -> Result<IAudioClient> {
        match &source {
            Source::IncludeTree(pid) => {
                activate_process_loopback(*pid, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE)
            }
            Source::ExcludeTree(pid) => {
                activate_process_loopback(*pid, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE)
            }
            Source::Input(id) => Ok(unsafe { device_by_id(id)?.Activate(CLSCTX_ALL, None)? }),
            Source::WholeDevice => {
                Ok(unsafe { default_render_device()?.Activate(CLSCTX_ALL, None)? })
            }
            Source::DefaultMicrophone => {
                Ok(unsafe { default_capture_device()?.Activate(CLSCTX_ALL, None)? })
            }
            Source::Pipe(_) => Err(anyhow!("a pipe is read, not captured")),
            Source::AllBut { .. } => Err(anyhow!("captured app by app, not as one")),
        }
    };
    // AUTOCONVERTPCM also matrixes channels, so a mono microphone arrives as stereo.
    let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    if source.is_loopback() {
        flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
    }
    // Made before the client, so it is closed after the client is released, however this
    // function is left (a device that is unplugged ends it with an error).
    let event = Event::new()?;
    let (client, float_format) = initialize(make_client, flags, buffer_100ns)?;

    unsafe {
        let capture: IAudioCaptureClient = client.GetService()?;
        client.SetEventHandle(event.0)?;
        client.Start()?;

        while !should_stop() {
            WaitForSingleObject(event.0, 100);
            while capture.GetNextPacketSize()? > 0 {
                let mut data = null_mut();
                let mut frames = 0u32;
                let mut buffer_flags = 0u32;
                let mut qpc = 0u64;
                capture.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut buffer_flags,
                    None,
                    Some(&mut qpc),
                )?;
                let received = clock.now();
                if frames > 0 {
                    let silent = buffer_flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                    let packet = AudioPacket {
                        samples: read_packet(data, frames, silent, float_format),
                        qpc: qpc as i64,
                        received,
                        silent,
                        discontinuity: buffer_flags
                            & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32
                            != 0,
                    };
                    capture.ReleaseBuffer(frames)?;
                    on_packet(packet);
                } else {
                    capture.ReleaseBuffer(frames)?;
                }
            }
        }

        // The audio client is released before the event handle it signals is closed
        // (`event` goes last), so the audio engine never signals a closed handle.
        let stopped = client.Stop();
        drop(capture);
        drop(client);
        stopped?;
    }
    Ok(())
}

/// Copies one packet out of the WASAPI buffer as interleaved f32 stereo.
unsafe fn read_packet(data: *mut u8, frames: u32, silent: bool, float_format: bool) -> Vec<f32> {
    let n = frames as usize * CHANNELS as usize;
    if silent || data.is_null() {
        return vec![0.0; n];
    }
    unsafe {
        if float_format {
            std::slice::from_raw_parts(data as *const f32, n).to_vec()
        } else {
            std::slice::from_raw_parts(data as *const i16, n)
                .iter()
                .map(|&s| s as f32 / 32768.0)
                .collect()
        }
    }
}

pub fn default_render_device() -> Result<IMMDevice> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .context("no default audio output device")
    }
}

/// A recording device (microphone, line in, capture card) as Windows lists it.
#[derive(Debug, Clone)]
pub struct InputDevice {
    /// Windows' endpoint id: what a track remembers.
    pub id: String,
    pub name: String,
    /// The one Windows uses by default.
    pub default: bool,
}

/// The recording devices that are plugged in and enabled.
pub fn input_devices() -> Result<Vec<InputDevice>> {
    let _com = Com::init();
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let default = enumerator
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .ok()
            .and_then(|d| device_id(&d).ok());
        let devices = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let mut out = Vec::new();
        for i in 0..devices.GetCount()? {
            let device = devices.Item(i)?;
            let id = device_id(&device)?;
            out.push(InputDevice {
                name: friendly_name(&device).unwrap_or_else(|_| "Input device".into()),
                default: default.as_deref() == Some(id.as_str()),
                id,
            });
        }
        Ok(out)
    }
}

/// The event an audio client signals when it has (or wants) samples. Closed when this
/// goes: declare it before the client, so the client is released first.
struct Event(HANDLE);

impl Event {
    fn new() -> Result<Self> {
        Ok(Self(unsafe {
            CreateEventW(None, false, false, PCWSTR::null())?
        }))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn device_by_id(id: &str) -> Result<IMMDevice> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        enumerator
            .GetDevice(&HSTRING::from(id))
            .context("that input device is not connected")
    }
}

fn device_id(device: &IMMDevice) -> Result<String> {
    unsafe {
        let id = device.GetId()?;
        let text = id.to_string();
        CoTaskMemFree(Some(id.0 as *const _));
        Ok(text?)
    }
}

fn friendly_name(device: &IMMDevice) -> Result<String> {
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        let value = store.GetValue(&PKEY_Device_FriendlyName)?;
        Ok(value.to_string())
    }
}

pub fn default_capture_device() -> Result<IMMDevice> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        enumerator
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .context("no microphone found")
    }
}

fn wave_format(float: bool) -> WAVEFORMATEX {
    let bits: u16 = if float { 32 } else { 16 };
    let block = CHANNELS * bits / 8;
    WAVEFORMATEX {
        wFormatTag: if float { 3 } else { 1 }, // IEEE float or PCM
        nChannels: CHANNELS,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * block as u32,
        nBlockAlign: block,
        wBitsPerSample: bits,
        cbSize: 0,
    }
}

/// Initializes a client for 48 kHz stereo, trying 32-bit float first, then 16-bit PCM.
/// Each attempt uses a fresh client because a failed `Initialize` can leave it unusable.
fn initialize(
    make_client: impl Fn() -> Result<IAudioClient>,
    flags: u32,
    buffer_100ns: i64,
) -> Result<(IAudioClient, bool)> {
    let mut last_error = None;
    for float in [true, false] {
        let client = make_client()?;
        let format = wave_format(float);
        match unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                buffer_100ns,
                0,
                &format,
                None,
            )
        } {
            Ok(()) => return Ok((client, float)),
            Err(e) => last_error = Some(e),
        }
    }
    Err(anyhow!(last_error.unwrap())).context("no 48 kHz stereo format accepted")
}

/// Signals a channel when `ActivateAudioInterfaceAsync` finishes.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct ActivationDone {
    done: mpsc::Sender<()>,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationDone_Impl {
    fn ActivateCompleted(
        &self,
        _op: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = self.done.send(());
        Ok(())
    }
}

fn activate_process_loopback(pid: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: mode,
            },
        },
    };
    // The blob points at `params` on our stack. PROPVARIANT's Drop would call
    // PropVariantClear and try to free it, so it must never be dropped.
    let prop = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: &mut params as *mut _ as *mut u8,
                    },
                },
            }),
        },
    });

    let (tx, rx) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = ActivationDone { done: tx }.into();
    unsafe {
        let op = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*prop as *const PROPVARIANT),
            &handler,
        )
        .context(
            "ActivateAudioInterfaceAsync failed (process loopback needs Windows 10 2004 or later)",
        )?;
        rx.recv_timeout(Duration::from_secs(5))
            .context("process loopback activation timed out")?;

        let mut hr = HRESULT(0);
        let mut activated = None;
        op.GetActivateResult(&mut hr, &mut activated)?;
        hr.ok()
            .context("Windows refused process loopback activation")?;
        Ok(activated
            .context("activation returned no interface")?
            .cast()?)
    }
}
