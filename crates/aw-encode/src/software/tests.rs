//! The encoders on real pictures: solid colors made on the GPU, converted to NV12 as the
//! app does, encoded, checked unit by unit and decoded back with Windows' decoder.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use aw_capture::gpu::{Gpu, GpuPriority, VENDOR_NVIDIA, adapters};
use aw_capture::nv12::Nv12Converter;
use aw_decode::{H264Decoder, Picture};
use aw_proto::h264::{nal_type, nal_units as units_of, picture_size};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::GUID;

use super::*;
use crate::h264::{Encoder, EncoderAdapter, H264Profile, HwEncoder, list_encoders};
use crate::mf::MediaFoundation;

const RED: [u8; 3] = [230, 20, 20];
const GREEN: [u8; 3] = [20, 200, 20];
const BLUE: [u8; 3] = [20, 20, 230];
const FPS: u32 = 30;
const TICKS: i64 = 10_000_000 / FPS as i64;

fn config((width, height): (u32, u32)) -> EncoderConfig {
    EncoderConfig {
        width,
        height,
        fps: FPS,
        bitrate_kbps: 2_000,
        profile: H264Profile::High,
        keyframe_interval_s: 10,
        tuning: Default::default(),
    }
}

fn device(gpu: &Gpu) -> EncoderDevice<'_> {
    EncoderDevice {
        device: &gpu.device,
        adapter_luid: gpu.adapter_luid,
        adapter_name: &gpu.adapter_name,
    }
}

/// A BGRA texture made from tightly packed pixels.
fn texture(device: &ID3D11Device, (w, h): (u32, u32), pixels: &[u8]) -> ID3D11Texture2D {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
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
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: w * 4,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    unsafe {
        device
            .CreateTexture2D(&desc, Some(&data), Some(&mut texture))
            .unwrap();
    }
    texture.unwrap()
}

fn solid(device: &ID3D11Device, size: (u32, u32), [r, g, b]: [u8; 3]) -> ID3D11Texture2D {
    texture(
        device,
        size,
        &[b, g, r, 255].repeat((size.0 * size.1) as usize),
    )
}

/// Encodes one picture of each color, asking for a keyframe before the pictures at
/// `keyframes`, and drains. Returns the encoded pictures in the order they came out.
fn encode(
    gpu: &Gpu,
    mut encoder: Encoder,
    size: (u32, u32),
    colors: &[[u8; 3]],
    keyframes: &[usize],
) -> Vec<EncodedFrame> {
    let mut converter = Nv12Converter::new(gpu, size.0, size.1, size.0, size.1, FPS).unwrap();
    let mut out = Vec::new();
    let mut next = 0;
    let mut draining = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "the encoder stalled");
        match encoder.poll().unwrap() {
            Some(EncoderEvent::Output(frame)) => out.push(frame),
            Some(EncoderEvent::DrainComplete) => break,
            Some(_) => {}
            None if encoder.wants_input() && next < colors.len() => {
                if keyframes.contains(&next) {
                    assert!(encoder.force_keyframe(), "no way to ask for a keyframe");
                }
                converter.load(&solid(&gpu.device, size, colors[next]));
                let nv12 = converter.convert().unwrap();
                encoder.submit(&nv12, next as i64 * TICKS, TICKS).unwrap();
                next += 1;
            }
            None if next == colors.len() && !draining => {
                encoder.begin_drain().unwrap();
                draining = true;
            }
            None => encoder.pause(),
        }
    }
    // The app's shutdown order (HwEncoder::finish).
    encoder.finish(Duration::from_secs(1));
    gpu.wait_idle(Duration::from_millis(500));
    drop(converter);
    drop(encoder);
    gpu.wait_idle(Duration::from_millis(500));
    out
}

/// The NAL unit types of one picture, in order.
fn types(data: &[u8]) -> Vec<u8> {
    units_of(data).into_iter().map(nal_type).collect()
}

/// Checks the picture starts with its SPS and PPS before the IDR slice, and returns the
/// SPS's picture size.
fn assert_starts_with_parameter_sets(data: &[u8], what: &str) -> (u32, u32) {
    let kinds = types(data);
    let at = |kind| kinds.iter().position(|&k| k == kind);
    let (Some(sps), Some(pps), Some(idr)) = (at(NAL_SPS), at(NAL_PPS), at(NAL_IDR)) else {
        panic!("{what}: SPS, PPS and IDR slice wanted, units are {kinds:?}");
    };
    assert!(
        sps < pps && pps < idr,
        "{what}: units in the wrong order: {kinds:?}"
    );
    let sps_unit = units_of(data)[sps];
    picture_size(sps_unit).unwrap()
}

/// The decoded picture's color at a point, as RGB.
fn color_at(gpu: &Gpu, picture: &Picture, x: u32, y: u32) -> [u8; 3] {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        picture.texture.GetDesc(&mut desc);
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            ..desc
        };
        let mut staging = None;
        gpu.device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .unwrap();
        let staging = staging.unwrap();
        gpu.context.CopyResource(&staging, &picture.texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .unwrap();
        let p = mapped
            .pData
            .cast::<u8>()
            .add(y as usize * mapped.RowPitch as usize + x as usize * 4);
        let bgr = [*p.add(2), *p.add(1), *p];
        gpu.context.Unmap(&staging, 0);
        bgr
    }
}

fn assert_color(gpu: &Gpu, picture: &Picture, want: [u8; 3], what: &str) {
    let (w, h) = (picture.width, picture.height);
    for (x, y) in [(w / 2, h / 2), (1, 1), (w - 2, h - 2)] {
        let got = color_at(gpu, picture, x, y);
        let near = got
            .iter()
            .zip(want)
            .all(|(a, b)| (*a as i32 - b as i32).abs() < 40);
        assert!(near, "{what}: {got:?} at {x},{y}, not {want:?}");
    }
}

fn decode(gpu: &Gpu, frames: &[EncodedFrame]) -> Vec<Picture> {
    let mut decoder = H264Decoder::new(&gpu.device).unwrap();
    let mut pictures = Vec::new();
    for frame in frames {
        pictures.extend(decoder.decode(&frame.data, frame.sample_time / 10).unwrap());
    }
    pictures.extend(decoder.flush().unwrap());
    pictures
}

/// One hardware session at a time: several at once crash the driver now and then.
static HARDWARE: Mutex<()> = Mutex::new(());

#[test]
fn software_stream_has_keyframes_on_request_each_with_its_parameter_sets() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    // 360 is not a whole number of macroblocks: the SPS must crop it.
    let size = (640, 360);
    let colors: Vec<[u8; 3]> = [RED; 4]
        .into_iter()
        .chain([GREEN; 4])
        .chain([BLUE; 4])
        .collect();
    let encoder = SwEncoder::new(&device(&gpu), &config(size)).unwrap();

    // The settings took: constant bitrate at the preset's rate, no B-frames.
    let codec = encoder
        .codec
        .clone()
        .expect("the software encoder has ICodecAPI");
    let value = |api: &GUID| unsafe { u32::try_from(&codec.GetValue(api).unwrap()).unwrap() };
    assert_eq!(
        value(&CODECAPI_AVEncCommonRateControlMode),
        eAVEncCommonRateControlMode_CBR.0 as u32
    );
    assert_eq!(value(&CODECAPI_AVEncCommonMeanBitRate), 2_000_000);
    assert_eq!(value(&CODECAPI_AVEncMPVDefaultBPictureCount), 0);
    drop(codec);

    let frames = encode(&gpu, encoder.into(), size, &colors, &[4, 8]);
    assert_eq!(frames.len(), colors.len());
    // In the order they went in, each with its own time: no B-frames, nothing dropped.
    let times: Vec<i64> = frames.iter().map(|f| f.sample_time).collect();
    let wanted: Vec<i64> = (0..colors.len() as i64).map(|i| i * TICKS).collect();
    assert_eq!(times, wanted);
    let keyframes: Vec<usize> = (0..frames.len()).filter(|&i| frames[i].keyframe).collect();
    assert_eq!(
        keyframes,
        [0, 4, 8],
        "keyframes at the start and where asked for"
    );
    for (i, frame) in frames.iter().enumerate() {
        if frame.keyframe {
            let what = format!("keyframe {i}");
            assert_eq!(assert_starts_with_parameter_sets(&frame.data, &what), size);
        } else {
            assert!(
                !types(&frame.data).contains(&NAL_IDR),
                "picture {i} is an IDR"
            );
        }
    }

    let pictures = decode(&gpu, &frames);
    assert_eq!(pictures.len(), colors.len());
    for (i, picture) in pictures.iter().enumerate() {
        assert_eq!((picture.width, picture.height), size);
        assert_color(&gpu, picture, colors[i], &format!("picture {i}"));
    }
    // A viewer that joins at the second keyframe starts there.
    let joined = decode(&gpu, &frames[4..]);
    assert_eq!(joined.len(), 8);
    for (i, picture) in joined.iter().enumerate() {
        assert_color(&gpu, picture, colors[4 + i], &format!("joined picture {i}"));
    }
}

#[test]
fn software_encodes_1080p_and_baseline() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    let size = (1920, 1080);
    let colors = [RED, RED, BLUE, BLUE, GREEN, GREEN];
    let mut cfg = config(size);
    cfg.profile = H264Profile::ConstrainedBaseline;
    let started = Instant::now();
    let encoder = SwEncoder::new(&device(&gpu), &cfg).unwrap();
    let frames = encode(&gpu, encoder.into(), size, &colors, &[]);
    eprintln!(
        "1080p baseline: {} pictures in {:?}",
        frames.len(),
        started.elapsed()
    );
    assert_eq!(frames.len(), colors.len());
    let sps = units_of(&frames[0].data)
        .into_iter()
        .find(|u| nal_type(u) == NAL_SPS)
        .expect("an SPS");
    // profile_idc 66: Baseline, which WebCodecs decodes as well as High.
    assert_eq!(sps[1], 66);
    assert_eq!(picture_size(sps).unwrap(), size);
    let pictures = decode(&gpu, &frames);
    assert_eq!(pictures.len(), colors.len());
    for (i, picture) in pictures.iter().enumerate() {
        assert_eq!((picture.width, picture.height), size);
        assert_color(&gpu, picture, colors[i], &format!("picture {i}"));
    }
}

/// The hardware encoder through the same `Encoder` as the software one, on this PC's card.
#[test]
fn hardware_encoder_runs_through_the_same_surface() {
    let _turn = HARDWARE.lock().unwrap_or_else(|e| e.into_inner());
    let _mf = MediaFoundation::start().unwrap();
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    let size = (640, 360);
    let colors: Vec<[u8; 3]> = [RED; 4].into_iter().chain([BLUE; 4]).collect();
    let encoder = HwEncoder::new(&device(&gpu), &config(size), 0).unwrap();
    let encoder = Encoder::from(encoder);
    assert!(encoder.is_hardware());
    eprintln!("hardware: {}", encoder.name());
    let frames = encode(&gpu, encoder, size, &colors, &[4]);
    assert_eq!(frames.len(), colors.len());
    assert!(frames[0].keyframe && frames[4].keyframe);
    assert_eq!(
        assert_starts_with_parameter_sets(&frames[0].data, "first"),
        size
    );
    let pictures = decode(&gpu, &frames);
    assert_eq!(pictures.len(), colors.len());
    for (i, picture) in pictures.iter().enumerate() {
        assert_color(&gpu, picture, colors[i], &format!("picture {i}"));
    }
}

#[test]
fn this_pc_lists_the_nvidia_encoder_and_the_software_one() {
    let _mf = MediaFoundation::start().unwrap();
    let cards: Vec<EncoderAdapter> = adapters()
        .unwrap()
        .into_iter()
        .map(|a| EncoderAdapter {
            luid: a.luid,
            name: a.name,
            vendor_id: a.vendor_id,
        })
        .collect();
    let encoders = list_encoders(&cards);
    for e in &encoders {
        let card = e
            .adapter
            .as_ref()
            .map_or("the processor", |a| a.name.as_str());
        eprintln!("{} on {card}", e.name);
    }
    let nvidia = encoders
        .iter()
        .find(|e| {
            e.adapter
                .as_ref()
                .is_some_and(|a| a.vendor_id == VENDOR_NVIDIA)
        })
        .expect("the NVIDIA card's encoder");
    assert!(nvidia.hardware());
    assert!(nvidia.name.contains("NVIDIA"), "{}", nvidia.name);
    // Once: the virtual display that shows up as a second RTX 2070 is not a card.
    let on_nvidia = encoders.iter().filter(|e| e.name == nvidia.name).count();
    assert_eq!(on_nvidia, 1, "the NVIDIA encoder is listed once");
    let software = encoders.last().expect("some encoder");
    assert!(!software.hardware());
    assert_eq!(software.name, SOFTWARE_NAME);
}

fn spans(data: &[u8]) -> Vec<NalSpan> {
    nal_spans(data).collect()
}

#[test]
fn parameter_sets_go_after_an_access_unit_delimiter() {
    let aud = [0, 0, 0, 1, 0x09, 0xf0];
    let idr = [0, 0, 1, 0x65, 0x88, 0x84];
    let sets = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68, 0xce];
    let picture: Vec<u8> = aud.iter().chain(&idr).copied().collect();
    let units: Vec<NalSpan> = nal_spans(&picture).collect();
    assert_eq!(
        units.iter().map(|u| u.kind).collect::<Vec<_>>(),
        [NAL_AUD, NAL_IDR]
    );
    let out = insert_parameter_sets(&picture, &units, &sets);
    assert_eq!(types(&out), [NAL_AUD, NAL_SPS, NAL_PPS, NAL_IDR]);
    assert_eq!(parameter_sets(&out, &spans(&out)), sets);
    // Without a delimiter they go first.
    let units = spans(&idr);
    assert_eq!(
        types(&insert_parameter_sets(&idr, &units, &sets)),
        [NAL_SPS, NAL_PPS, NAL_IDR]
    );
    // Only an SPS is not a set.
    assert!(parameter_sets(&sets[..8], &spans(&sets[..8])).is_empty());
}

/// How the software encoder keeps up with moving 1080p pictures at 60 fps, beside the
/// hardware one, at the GPU priority the app uses (a game may be running). Measured on
/// the test PC with a game running: software ~15 ms from submit to output, ~7 ms of it
/// blocking, 6.5 Mbit/s for 6 on the scene; hardware ~3 ms. Without a game, at 6 slices:
/// software ~13 ms on ~16 ms of processor time a picture. `AW_SW_THREADS` sets the slice
/// count and `AW_SW_HEIGHT=1440` measures 1440p (see `worker_threads`). Run with
/// `--release --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn software_1080p60_speed() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = Gpu::new(GpuPriority::Realtime).unwrap();
    // `AW_SW_HEIGHT=1440` measures 2560x1440 instead.
    let height: u32 = std::env::var("AW_SW_HEIGHT")
        .ok()
        .and_then(|h| h.parse().ok())
        .unwrap_or(1080);
    let size = (height * 16 / 9, height);
    let (w, h) = (size.0 as usize, size.1 as usize);
    let mut seed = 1u32;
    let noise: Vec<u8> = (0..(2 * w * h * 4))
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        })
        .collect();
    // Noise moving 8 pixels a picture: every block changes, nothing compresses.
    let moving_noise: Vec<ID3D11Texture2D> = (0..8)
        .map(|i| {
            let offset = i * 8 * 4;
            texture(&gpu.device, size, &noise[offset..offset + w * h * 4])
        })
        .collect();
    // Grain over a gradient with a square moving across: closer to a game.
    let scene: Vec<ID3D11Texture2D> = (0..8)
        .map(|i| {
            let mut px = Vec::with_capacity(w * h * 4);
            for y in 0..h {
                for x in 0..w {
                    let grain = noise[(y * w + x) * 4 + i] / 16;
                    let inside = (x + w - i * 24) % w < 300 && (400..700).contains(&y);
                    let v = if inside {
                        240
                    } else {
                        (x / 8) as u8 / 2 + grain
                    };
                    px.extend_from_slice(&[v, v / 2 + grain, (y / 5) as u8, 255]);
                }
            }
            texture(&gpu.device, size, &px)
        })
        .collect();
    let _turn = HARDWARE.lock().unwrap_or_else(|e| e.into_inner());
    let runs = [
        ("noise", &moving_noise, false),
        ("noise", &moving_noise, true),
        ("scene", &scene, false),
        ("scene", &scene, true),
    ];
    for (what, pictures, hardware) in runs {
        let mut cfg = config(size);
        cfg.fps = 60;
        cfg.bitrate_kbps = 6_000;
        let mut encoder = if hardware {
            Encoder::from(HwEncoder::new(&device(&gpu), &cfg, 0).unwrap())
        } else {
            Encoder::from(SwEncoder::new(&device(&gpu), &cfg).unwrap())
        };
        let mut converter = Nv12Converter::new(&gpu, size.0, size.1, size.0, size.1, 60).unwrap();
        let count = 120;
        let (mut busy, mut through) = (Duration::ZERO, Duration::ZERO);
        let (mut bytes, mut slices) = (0, 0);
        let (cpu_before, wall_before) = (process_cpu(), Instant::now());
        for i in 0..count {
            while !encoder.wants_input() {
                encoder.poll().unwrap();
                encoder.pause();
            }
            converter.load(&pictures[i % pictures.len()]);
            let nv12 = converter.convert().unwrap();
            let submitted = Instant::now();
            encoder.submit(&nv12, i as i64 * TICKS, TICKS).unwrap();
            busy += submitted.elapsed();
            loop {
                let t = Instant::now();
                let event = encoder.poll().unwrap();
                busy += t.elapsed();
                match event {
                    Some(EncoderEvent::Output(frame)) => {
                        bytes += frame.data.len();
                        slices = types(&frame.data)
                            .iter()
                            .filter(|&&t| t == 1 || t == 5)
                            .count();
                        break;
                    }
                    Some(_) => {}
                    None => encoder.pause(),
                }
            }
            through += submitted.elapsed();
        }
        let (cpu, wall) = (process_cpu() - cpu_before, wall_before.elapsed());
        encoder.finish(Duration::from_secs(1));
        let ms = |d: Duration| d.as_secs_f64() * 1000.0 / count as f64;
        eprintln!(
            "{what} at {height}p, {} ({} threads, {slices} slices): {:.1} ms a picture from submit to output, {:.1} ms of it blocking,              {:.1} ms of processor time a picture ({:.1} cores while busy), {:.0} kbit/s",
            encoder.name(),
            worker_threads(),
            ms(through),
            ms(busy),
            ms(cpu),
            cpu.as_secs_f64() / wall.as_secs_f64(),
            bytes as f64 * 8.0 * 60.0 / count as f64 / 1000.0
        );
        drop(converter);
        drop(encoder);
    }
}

/// The processor time this process has used, on all its threads.
fn process_cpu() -> Duration {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut created, mut exited, mut kernel, mut user) = Default::default();
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    }
    .unwrap();
    let ticks = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
    Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}

/// Writes 120 pictures of a moving 1080p pattern from each encoder, for decoding them
/// elsewhere: `[u32 length LE][u8 keyframe][Annex B]` per picture, as `aw-sw.bin` and
/// `aw-hw.bin` in `AW_DUMP_DIR` (or the temp folder).
/// `cargo test -p aw-encode dump_streams -- --ignored`.
#[test]
#[ignore]
fn dump_streams() {
    let _turn = HARDWARE.lock().unwrap_or_else(|e| e.into_inner());
    let _mf = MediaFoundation::start().unwrap();
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    let size = (1920u32, 1080u32);
    let dir = std::env::var_os("AW_DUMP_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let pattern = |n: u32| -> Vec<u8> {
        let mut px = vec![0u8; (size.0 * size.1 * 4) as usize];
        for y in 0..size.1 {
            for x in 0..size.0 {
                let i = ((y * size.0 + x) * 4) as usize;
                let v = ((x + 6 * n) ^ (y + 3 * n)) as u8;
                px[i] = v;
                px[i + 1] = v.wrapping_mul(3).wrapping_add(n as u8);
                px[i + 2] = (x / 8 + y / 8 + n) as u8;
                px[i + 3] = 255;
            }
        }
        px
    };
    let frames: Vec<Vec<u8>> = (0..120).map(pattern).collect();
    for (name, software) in [("aw-sw.bin", true), ("aw-hw.bin", false)] {
        let cfg = EncoderConfig {
            fps: 60,
            ..config(size)
        };
        let mut encoder: Encoder = if software {
            SwEncoder::new(&device(&gpu), &cfg).unwrap().into()
        } else {
            HwEncoder::new(&device(&gpu), &cfg, 0).unwrap().into()
        };
        let mut converter = Nv12Converter::new(&gpu, size.0, size.1, size.0, size.1, 60).unwrap();
        let (mut out, mut next, mut draining) = (Vec::new(), 0usize, false);
        loop {
            match encoder.poll().unwrap() {
                Some(EncoderEvent::Output(f)) => {
                    out.extend((f.data.len() as u32).to_le_bytes());
                    out.push(f.keyframe as u8);
                    out.extend(&f.data);
                }
                Some(EncoderEvent::DrainComplete) => break,
                Some(_) => {}
                None if encoder.wants_input() && next < frames.len() => {
                    converter.load(&texture(&gpu.device, size, &frames[next]));
                    let nv12 = converter.convert().unwrap();
                    encoder
                        .submit(&nv12, next as i64 * 166_667, 166_667)
                        .unwrap();
                    next += 1;
                }
                None if next == frames.len() && !draining => {
                    encoder.begin_drain().unwrap();
                    draining = true;
                }
                None => encoder.pause(),
            }
        }
        encoder.finish(Duration::from_secs(1));
        gpu.wait_idle(Duration::from_millis(500));
        drop(converter);
        drop(encoder);
        gpu.wait_idle(Duration::from_millis(500));
        std::fs::write(dir.join(name), &out).unwrap();
        eprintln!(
            "{name}: {} bytes, {:.1} Mbit/s for a {} kbit/s target",
            out.len(),
            out.len() as f64 * 8.0 / 2.0 / 1e6,
            cfg.bitrate_kbps
        );
    }
}
