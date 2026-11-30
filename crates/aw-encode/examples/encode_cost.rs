//! What encoding costs the graphics card's video encoder, the way a shared screen runs
//! it: made-up pictures (nothing of the screen is read) converted to NV12 and encoded by
//! the hardware encoder at a size, a rate and a "quality or speed" setting, for some
//! seconds. Prints how many pictures went in, how many bytes came out and how long a
//! picture was in the encoder. Run it with the GPU engine counters sampled for its
//! process alongside (`\GPU Engine(pid_<pid>_*engtype_VideoEncode)\Utilization Percentage`).
//!
//! `cargo run --release -p aw-encode --example encode_cost -- <width> <height> <fps> <seconds> <speed: none|live|0..100> <moving|still|idle> [kbps]`
//!
//! - `moving`: another picture every time, as a game is.
//! - `still`: the same picture every time at the full rate, as an unchanged screen was sent.
//! - `idle`: the same picture four times a second, as an unchanged screen is sent now.
//!
//! After those, in any order:
//! - `program=<path>`: a plugin's encoder program (`aw_plugin::encoder`) in place of
//!   Windows' hardware encoder; `open` as the seconds starts it and opens the stream only.
//! - `frames=<n>`: stop after this many pictures.
//! - `dump=<path>`: the encoded stream, written to a file.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use aw_capture::gpu::{Gpu, GpuPriority};
use aw_capture::nv12::Nv12Converter;
use aw_encode::h264::{Encoder, EncoderConfig, EncoderDevice, EncoderEvent, H264Profile, HwEncoder, ProgramEncoder, ProgramSpec, Tuning};
use aw_encode::mf::MediaFoundation;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

/// A picture with something in it for the encoder to do: bands of color and blocks that
/// are somewhere else in each of the `n` pictures.
fn picture(device: &ID3D11Device, (w, h): (u32, u32), n: u32) -> Result<ID3D11Texture2D> {
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let mut seed = 0x9E37_79B9u32.wrapping_mul(n + 1);
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            pixels[i] = ((x + n * 24) % 256) as u8;
            pixels[i + 1] = ((y + n * 16) % 256) as u8;
            pixels[i + 2] = (((x + y) / 4 + n * 8) % 256) as u8;
            pixels[i + 3] = 255;
        }
    }
    for _ in 0..400 {
        let (bx, by) = (next() % w.saturating_sub(64).max(1), next() % h.saturating_sub(64).max(1));
        let color = next().to_le_bytes();
        for y in by..(by + 48).min(h) {
            for x in bx..(bx + 48).min(w) {
                let i = ((y * w + x) * 4) as usize;
                pixels[i..i + 3].copy_from_slice(&color[..3]);
            }
        }
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: w * 4,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, Some(&data), Some(&mut texture))? };
    Ok(texture.unwrap())
}

/// The kinds of the NAL units in an Annex-B picture, in order (7 the stream's header, 8
/// the pictures', 5 a keyframe's slice, 1 another picture's).
fn nal_units(data: &[u8]) -> Vec<u8> {
    let mut kinds = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            kinds.push(data[i + 3] & 0x1f);
            i += 3;
        } else {
            i += 1;
        }
    }
    kinds
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let number = |i: usize, usual: u32| args.get(i).and_then(|a| a.parse().ok()).unwrap_or(usual);
    let size = (number(1, 1920), number(2, 1080));
    let fps = number(3, 60).clamp(1, 240);
    let seconds = number(4, 10) as u64;
    let speed: Option<u32> = args.get(5).and_then(|a| a.parse().ok());
    let mode = args.get(6).map(String::as_str).unwrap_or("moving").to_string();
    let kbps = number(7, 4000);
    if !["moving", "still", "idle"].contains(&mode.as_str()) {
        bail!("the last word is moving, still or idle");
    }

    let _mf = MediaFoundation::start()?;
    let gpu = Gpu::new(GpuPriority::Realtime)?;
    let config = EncoderConfig {
        width: size.0,
        height: size.1,
        fps,
        bitrate_kbps: kbps,
        profile: H264Profile::High,
        keyframe_interval_s: 10,
        // `live`: what a share in a call is encoded with.
        tuning: if args.get(5).is_some_and(|a| a == "live") {
            Tuning::live()
        } else {
            Tuning {
                quality_vs_speed: speed,
                // `twopass=1` among the arguments: for an encoder that has the pass.
                two_pass: args.iter().any(|a| a == "twopass=1"),
                // `codec=hevc`: for a program that encodes it.
                codec: if args.iter().any(|a| a == "codec=hevc") { aw_encode::h264::Codec::Hevc } else { aw_encode::h264::Codec::H264 },
                ..Tuning::default()
            }
        },
    };
    let device = EncoderDevice {
        device: &gpu.device,
        adapter_luid: gpu.adapter_luid,
        adapter_name: &gpu.adapter_name,
    };
    let named = |key: &str| args.iter().skip(7).find_map(|a| a.strip_prefix(key).and_then(|a| a.strip_prefix('=')).map(str::to_string));
    let frames: Option<u64> = named("frames").and_then(|n| n.parse().ok());
    let mut dump = named("dump").map(std::fs::File::create).transpose()?;
    let mut encoder = match named("program") {
        Some(program) => {
            let program = std::path::PathBuf::from(program);
            let spec = ProgramSpec {
                name: "encoder program".into(),
                folder: program.parent().map(Into::into).unwrap_or_default(),
                program,
                settings: Default::default(),
                priority: "realtime",
                log: std::sync::Arc::new(|line| println!("  program: {line}")),
            };
            Encoder::from(ProgramEncoder::new(&device, &config, &spec)?)
        }
        None => Encoder::from(HwEncoder::new(&device, &config, 0)?),
    };
    if args.get(4).is_some_and(|a| a == "open") {
        println!("pid {} {} opened {}x{}; closing", std::process::id(), encoder.name(), size.0, size.1);
        drop(encoder);
        return Ok(());
    }
    let mut converter = Nv12Converter::new(&gpu, size.0, size.1, size.0, size.1, fps)?;
    let pictures: Vec<ID3D11Texture2D> = (0..8).map(|n| picture(&gpu.device, size, n)).collect::<Result<_>>()?;
    println!(
        "pid {} {} {}x{} at {fps} fps, {kbps} kbit/s, speed {speed:?}, {mode}, {seconds} s",
        std::process::id(),
        encoder.name(),
        size.0,
        size.1
    );

    let ticks = 10_000_000 / fps as i64;
    let interval = Duration::from_secs(1) / fps;
    // Unchanged, a picture goes out four times a second.
    let spacing = if mode == "idle" { Duration::from_millis(250) } else { interval };
    let begun = Instant::now();
    let mut next = begun;
    let (mut sent, mut got, mut bytes, mut keys) = (0u64, 0u64, 0u64, 0u64);
    let mut in_flight: HashMap<i64, Instant> = HashMap::new();
    let mut waits: Vec<f64> = Vec::new();
    while begun.elapsed() < Duration::from_secs(seconds) && frames.is_none_or(|n| got < n) {
        while let Some(event) = encoder.poll()? {
            if let EncoderEvent::Output(frame) = event {
                got += 1;
                keys += frame.keyframe as u64;
                bytes += frame.data.len() as u64;
                if got == 1 {
                    println!("first picture: {} bytes, keyframe {}, NAL units {:?}", frame.data.len(), frame.keyframe, nal_units(&frame.data));
                }
                if let Some(file) = dump.as_mut() {
                    use std::io::Write;
                    file.write_all(&frame.data)?;
                }
                if let Some(at) = in_flight.remove(&frame.sample_time) {
                    waits.push(at.elapsed().as_secs_f64() * 1000.0);
                }
            }
        }
        let now = Instant::now();
        if now >= next && encoder.wants_input() && frames.is_none_or(|n| sent < n) {
            // A keyframe asked for part of the way in, as when someone joins.
            if sent == 90 {
                encoder.force_keyframe();
            }
            let which = if mode == "moving" { sent as usize % pictures.len() } else { 0 };
            converter.load(&pictures[which]);
            let nv12 = converter.convert()?;
            let time = (begun.elapsed().as_secs_f64() * 10_000_000.0) as i64;
            encoder.submit(&nv12, time, ticks)?;
            in_flight.insert(time, Instant::now());
            sent += 1;
            next += spacing;
            if now > next + spacing {
                next = now + spacing;
            }
        }
        encoder.pause();
    }
    let secs = begun.elapsed().as_secs_f64();
    waits.sort_by(|a, b| a.total_cmp(b));
    let at = |share: f64| waits.get(((waits.len() as f64 * share) as usize).min(waits.len().saturating_sub(1))).copied().unwrap_or(0.0);
    println!(
        "sent {sent} ({:.1}/s), got {got} ({keys} keyframes), {:.0} kbit/s, in the encoder {:.1} ms median, {:.1} ms at the 99th percentile",
        sent as f64 / secs,
        bytes as f64 * 8.0 / secs / 1000.0,
        at(0.5),
        at(0.99)
    );
    // The app's order: the encoder finished, the card idle, the converter let go, then the encoder.
    encoder.finish(Duration::from_secs(1));
    gpu.wait_idle(Duration::from_millis(500));
    drop(converter);
    drop(encoder);
    gpu.wait_idle(Duration::from_millis(500));
    Ok(())
}
