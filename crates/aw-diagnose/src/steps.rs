//! The checks, each run in a process of its own (`aw-diagnose --step <name>`): what the
//! app does with the graphics card, the screen, the encoders and the sound, done with
//! the app's own code. A check that fails prints why and ends with 1; one that crashes
//! prints where, and ends with the fault's code.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use aw_capture::audio::{Source, capture_stream};
use aw_capture::capture::{Capture, CaptureOptions, Target, monitors};
use aw_capture::gpu::{Gpu, GpuPriority, adapters};
use aw_capture::nv12::Nv12Converter;
use aw_encode::h264::{
    Encoder, EncoderAdapter, EncoderConfig, EncoderDevice, EncoderEvent, EncoderInfo, H264Profile, HwEncoder, SwEncoder,
    list_encoders,
};
use aw_encode::mf::MediaFoundation;
use windows::Win32::Foundation::{HMODULE, MAX_PATH};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    ID3D11Device, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIDevice, IDXGIFactory1};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Diagnostics::Debug::{
    EXCEPTION_POINTERS, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode, SetUnhandledExceptionFilter,
};
#[cfg(target_arch = "x86_64")]
use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, RtlLookupFunctionEntry, RtlVirtualUnwind, UNW_FLAG_NHANDLER};
#[cfg(target_arch = "x86_64")]
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
};
use windows::core::{Interface, PCWSTR};

/// The size and rate the encoders are tried at.
const SIZE: (u32, u32) = (1280, 720);
const FPS: u32 = 30;
/// How many pictures go through each encoder.
const PICTURES: usize = 60;

/// Runs one check and gives the process's exit code.
pub fn run(name: &str, arg: Option<&str>) -> i32 {
    unsafe {
        // A crash ends the check at once, with no Windows dialog in the way.
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        SetUnhandledExceptionFilter(Some(fault));
    }
    let result = match name {
        "cards" => cards(),
        "device" => device(),
        "screen" => screen(),
        "encoders" => encoders(),
        "encoder" => arg
            .and_then(|a| a.parse().ok())
            .context("which encoder?")
            .and_then(encoder),
        "canvas" => canvas(),
        "audio" => audio(),
        "opus" => opus(),
        // Not part of a run: shows that a crash is caught and named (`--step fault`).
        "fault" => {
            unsafe { std::ptr::null_mut::<u32>().write_volatile(1) };
            Ok(())
        }
        _ => Err(anyhow::anyhow!("there is no check named {name}")),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            println!("FAILED: {e:#}");
            1
        }
    }
}

/// A fault nothing handled: printed as the module it happened in and how far into it
/// (as the app's crash log does), then the check ends with the fault's code.
unsafe extern "system" fn fault(info: *const EXCEPTION_POINTERS) -> i32 {
    let (code, address) = unsafe {
        match info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) {
            Some(record) => (record.ExceptionCode.0 as u32, record.ExceptionAddress as usize),
            None => (0, 0),
        }
    };
    let thread = std::thread::current();
    println!("CRASH: fault 0x{code:08X} at {} on thread '{}'", place(address), thread.name().unwrap_or("unnamed"));
    #[cfg(target_arch = "x86_64")]
    println!("The calls that led to it, innermost first:\n  {}", unsafe { calls(info) }.join("\n  "));
    // EXCEPTION_EXECUTE_HANDLER: the process ends here, with the fault's code.
    1
}

/// An address as the module it is in and how far into it.
fn place(address: usize) -> String {
    let mut module = HMODULE::default();
    let mut name = [0u16; MAX_PATH as usize];
    unsafe {
        let found = GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(address as *const u16),
            &mut module,
        );
        if found.is_ok() {
            let length = GetModuleFileNameW(Some(module), &mut name) as usize;
            let path = String::from_utf16_lossy(&name[..length]);
            format!("{path}+0x{:X}", address.wrapping_sub(module.0 as usize))
        } else {
            format!("0x{address:X}")
        }
    }
}

/// The calls a fault happened in, innermost first (the app's crash log walks the stack
/// the same way).
#[cfg(target_arch = "x86_64")]
unsafe fn calls(info: *const EXCEPTION_POINTERS) -> Vec<String> {
    let Some(context) = (unsafe { info.as_ref().and_then(|i| i.ContextRecord.as_ref()) }) else {
        return Vec::new();
    };
    let mut context = *context;
    let mut found = Vec::new();
    for _ in 0..48 {
        let at = context.Rip;
        if at == 0 {
            break;
        }
        found.push(place(at as usize));
        let mut base = 0u64;
        let entry = unsafe { RtlLookupFunctionEntry(at, &mut base, None) };
        if entry.is_null() {
            // A function with no table keeps nothing on the stack: its caller is on top.
            let mut caller = 0u64;
            let read = unsafe {
                ReadProcessMemory(GetCurrentProcess(), context.Rsp as *const _, (&raw mut caller).cast(), 8, None)
            };
            if read.is_err() {
                break;
            }
            context.Rip = caller;
            context.Rsp += 8;
        } else {
            let (mut data, mut frame) = (std::ptr::null_mut(), 0u64);
            unsafe { RtlVirtualUnwind(UNW_FLAG_NHANDLER, base, at, entry, &mut context, &mut data, &mut frame, None) };
        }
    }
    found
}

fn wide(text: &[u16]) -> String {
    let len = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..len])
}

/// Every graphics card Windows lists, with its driver's version and its monitors, then
/// the ones the app offers.
fn cards() -> Result<()> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.context("DXGI gave no factory")?;
    let mut index = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
        let d = unsafe { adapter.GetDesc1() }?;
        let driver = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }
            .map(|v| format!("{}.{}.{}.{}", (v >> 48) & 0xFFFF, (v >> 32) & 0xFFFF, (v >> 16) & 0xFFFF, v & 0xFFFF))
            .unwrap_or_else(|e| format!("unknown ({e})"));
        let software = d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
        println!(
            "Card {index}: {}{}\n  vendor {:04X}, device {:04X}, revision {:02X}, driver {driver}\n  memory: {} MB of its own, {} MB shared",
            wide(&d.Description),
            if software { " (software)" } else { "" },
            d.VendorId,
            d.DeviceId,
            d.Revision,
            d.DedicatedVideoMemory >> 20,
            d.SharedSystemMemory >> 20,
        );
        let mut output = 0;
        while let Ok(out) = unsafe { adapter.EnumOutputs(output) } {
            if let Ok(o) = unsafe { out.GetDesc() } {
                let r = o.DesktopCoordinates;
                println!("  monitor {}: {}x{} at {},{}", wide(&o.DeviceName), r.right - r.left, r.bottom - r.top, r.left, r.top);
            }
            output += 1;
        }
        index += 1;
    }
    if index == 0 {
        bail!("Windows lists no graphics card");
    }
    let offered = adapters()?;
    println!("The app offers:");
    for a in &offered {
        println!("  {} ({}){}", a.name, a.vendor().as_str(), if a.default { ", the default" } else { "" });
    }
    if offered.is_empty() {
        bail!("none of the cards is one the app can use");
    }
    Ok(())
}

/// The Direct3D 11 device everything else is done on.
fn device() -> Result<()> {
    let gpu = Gpu::new(GpuPriority::Realtime)?;
    println!("Direct3D 11 device on {}\nGPU priority: {}", gpu.adapter_name, gpu.priority);
    Ok(())
}

/// The primary monitor captured for three seconds and converted the way a shared screen is.
fn screen() -> Result<()> {
    for m in monitors() {
        println!("Monitor {}: {} {}x{}{}", m.index, m.name, m.width, m.height, if m.primary { " (primary)" } else { "" });
    }
    let gpu = Gpu::new(GpuPriority::Realtime)?;
    let mut capture = Capture::open(&gpu, Target::Monitor(None), CaptureOptions { fps: FPS })?;
    println!("Capturing {}x{} by {}", capture.width, capture.height, capture.way());
    if let Some(note) = capture.note() {
        println!("Note: {note}");
    }
    let mut converter = Nv12Converter::new(&gpu, capture.width, capture.height, SIZE.0, SIZE.1, FPS)?;
    let begun = Instant::now();
    let mut taken = 0;
    while begun.elapsed() < Duration::from_secs(3) {
        let got = match capture.take()? {
            Some(frame) => {
                converter.load_direct(&frame.texture, frame.content_width, frame.content_height)?;
                true
            }
            None => false,
        };
        if got {
            converter.convert()?;
            taken += 1;
        }
        capture.wait(Duration::from_millis(100));
    }
    capture.stop();
    gpu.wait_idle(Duration::from_millis(500));
    println!("{taken} pictures taken and converted in 3 s");
    if taken == 0 {
        bail!("the capture gave no picture");
    }
    Ok(())
}

fn encoder_list() -> Result<Vec<EncoderInfo>> {
    let cards: Vec<EncoderAdapter> = adapters()?
        .into_iter()
        .map(|a| EncoderAdapter {
            luid: a.luid,
            name: a.name,
            vendor_id: a.vendor_id,
        })
        .collect();
    Ok(list_encoders(&cards))
}

/// The H.264 encoders the app would offer, one `ENCODER` line each (the report counts them).
fn encoders() -> Result<()> {
    let _mf = MediaFoundation::start()?;
    let list = encoder_list()?;
    for (n, e) in list.iter().enumerate() {
        match &e.adapter {
            Some(card) => println!("ENCODER {n}: {} on {}", e.name, card.name),
            None => println!("ENCODER {n}: {}", e.name),
        }
    }
    if list.is_empty() {
        bail!("this PC has no H.264 encoder (a Windows N edition needs the Media Feature Pack)");
    }
    Ok(())
}

/// A BGRA texture of one grey.
fn solid(device: &ID3D11Device, (w, h): (u32, u32), level: u8) -> Result<ID3D11Texture2D> {
    let pixels = [level, level, level, 255].repeat((w * h) as usize);
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: w * 4,
        SysMemSlicePitch: 0,
    };
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, Some(&data), Some(&mut texture)) }.context("could not make a test picture")?;
    texture.context("Direct3D returned no texture")
}

/// Encoder `n` of the list opened as the app opens it, given two seconds of pictures, and
/// what it made decoded again as a viewer would.
fn encoder(n: usize) -> Result<()> {
    let _mf = MediaFoundation::start()?;
    let list = encoder_list()?;
    let info = list.get(n).context("that encoder is no longer listed")?;
    let gpu = match &info.adapter {
        Some(card) => Gpu::on_adapter(card.luid, GpuPriority::Realtime)?,
        None => Gpu::new(GpuPriority::Realtime)?,
    };
    println!("{} with pictures on {}", info.name, gpu.adapter_name);
    let mut converter = Nv12Converter::new(&gpu, SIZE.0, SIZE.1, SIZE.0, SIZE.1, FPS)?;
    let device = EncoderDevice {
        device: &gpu.device,
        adapter_luid: gpu.adapter_luid,
        adapter_name: &gpu.adapter_name,
    };
    let config = EncoderConfig {
        width: SIZE.0,
        height: SIZE.1,
        fps: FPS,
        bitrate_kbps: 4_000,
        profile: H264Profile::High,
        keyframe_interval_s: 2,
        tuning: Default::default(),
    };
    let mut encoder: Encoder = match &info.adapter {
        Some(_) => HwEncoder::new(&device, &config, info.index)?.into(),
        None => SwEncoder::new(&device, &config)?.into(),
    };
    println!("Opened");

    let ticks = 10_000_000 / FPS as i64;
    let mut stream: Vec<(Vec<u8>, i64)> = Vec::new();
    let (mut next, mut draining, mut keyframes) = (0usize, false, 0);
    let begun = Instant::now();
    loop {
        if begun.elapsed() > Duration::from_secs(15) {
            bail!("the encoder stalled: {next} pictures in, {} out after 15 s", stream.len());
        }
        match encoder.poll()? {
            Some(EncoderEvent::Output(frame)) => {
                keyframes += usize::from(frame.keyframe);
                stream.push((frame.data, frame.sample_time / 10));
            }
            Some(EncoderEvent::DrainComplete) => break,
            Some(_) => {}
            None if encoder.wants_input() && next < PICTURES => {
                converter.load(&solid(&gpu.device, SIZE, (next * 4) as u8)?);
                let nv12 = converter.convert()?;
                encoder.submit(&nv12, next as i64 * ticks, ticks)?;
                next += 1;
            }
            None if next == PICTURES && !draining => {
                encoder.begin_drain()?;
                draining = true;
            }
            None => encoder.pause(),
        }
    }
    let bytes: usize = stream.iter().map(|(data, _)| data.len()).sum();
    println!(
        "Encoded {} of {PICTURES} pictures ({keyframes} keyframes, {bytes} bytes) in {} ms",
        stream.len(),
        begun.elapsed().as_millis()
    );
    // The app's shutdown order.
    gpu.wait_idle(Duration::from_millis(500));
    drop(converter);
    encoder.finish(Duration::from_millis(500));
    drop(encoder);
    gpu.wait_idle(Duration::from_millis(500));
    println!("Closed");
    if stream.len() != PICTURES {
        bail!("the encoder lost pictures");
    }

    let mut decoder = aw_decode::H264Decoder::new(&gpu.device)?;
    let mut shown = 0;
    for (data, time) in &stream {
        shown += decoder.decode(data, *time)?.len();
    }
    shown += decoder.flush()?.len();
    println!(
        "Decoded {shown} pictures {}",
        if decoder.on_gpu() { "on the graphics card" } else { "on the processor" }
    );
    drop(decoder);
    gpu.wait_idle(Duration::from_millis(500));
    if shown == 0 {
        bail!("the decoder showed nothing of what the encoder made");
    }
    Ok(())
}

/// The Studio's canvas: Direct3D 12 on the card the pictures are on, one picture drawn.
fn canvas() -> Result<()> {
    for a in aw_canvas::adapters() {
        let i = a.get_info();
        println!("Direct3D 12 card: {} ({:?}, driver {} {})", i.name, i.device_type, i.driver, i.driver_info);
    }
    let gpu = Gpu::new(GpuPriority::Realtime)?;
    let mut compositor = aw_canvas::d3d11::Compositor::new(&gpu.device, &gpu.context, SIZE.0, SIZE.1, aw_canvas::Filter::Fast)?;
    println!("Canvas made on {}", gpu.adapter_name);
    compositor.upload(1, 64, 64, &[128u8; 64 * 64 * 4])?;
    compositor.render(&[])?;
    gpu.wait_idle(Duration::from_millis(500));
    println!("Drawn");
    Ok(())
}

/// The sound devices, then one second of what the PC plays and one of the microphone.
fn audio() -> Result<()> {
    // The app's threads have COM by the time they ask for a device.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    aw_capture::audio::default_render_device().context("Windows has no default output device")?;
    println!("Default output device: found");
    let inputs = aw_capture::audio::input_devices()?;
    for input in &inputs {
        println!("Input: {}{}", input.name, if input.default { " (default)" } else { "" });
    }
    if inputs.is_empty() {
        println!("Inputs: none");
    }
    match aw_capture::processes::audio_apps(std::process::id()) {
        Ok(apps) => println!("Apps with sound: {}", apps.iter().map(|a| a.exe.as_str()).collect::<Vec<_>>().join(", ")),
        Err(e) => println!("Apps with sound could not be listed: {e:#}"),
    }
    let listen = |source: Source| -> Result<(u32, usize)> {
        let begun = Instant::now();
        let (mut packets, mut frames) = (0u32, 0usize);
        capture_stream(
            source,
            20,
            || begun.elapsed() > Duration::from_secs(1),
            |packet| {
                packets += 1;
                frames += packet.frames();
            },
        )?;
        Ok((packets, frames))
    };
    let (packets, frames) = listen(Source::WholeDevice)?;
    println!("What the PC plays: {packets} packets, {frames} samples in 1 s (none is normal while nothing plays)");
    match listen(Source::DefaultMicrophone) {
        Ok((packets, frames)) => println!("Default microphone: {packets} packets, {frames} samples in 1 s"),
        Err(e) => println!("Default microphone: {e:#} (normal on a PC with none, or with microphone access off)"),
    }
    Ok(())
}

/// The Opus encoder: one second of silence.
fn opus() -> Result<()> {
    let mut encoder = aw_encode::opus::OpusTrackEncoder::new(128_000)?;
    let packets = encoder.push(&vec![0.0f32; 48_000 * 2])?;
    println!("{} packets from 1 s", packets.len());
    if packets.is_empty() {
        bail!("the Opus encoder made nothing");
    }
    Ok(())
}
