//! Decoding real streams on the real GPU: H.264 from the app's own hardware encoder and
//! from Windows' software encoder (for B-frames), AAC from Windows' AAC encoder, and a
//! JPEG written with WIC. Nothing touches the disk.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use aw_capture::gpu::{Gpu, GpuPriority};
use aw_capture::nv12::Nv12Converter;
use aw_encode::aac::{AacEncoder, audio_specific_config};
use aw_encode::h264::{EncoderConfig, EncoderDevice, EncoderEvent, H264Profile, HwEncoder};
use aw_encode::mf::MediaFoundation;
use aw_proto::h264::{NAL_IDR, nal_type, nal_units, parameter_sets};
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

use crate::audio::tests::adts;
use crate::convert::texture_with;
use crate::mf::{Output, Transform, memory_sample, sample_bytes};
use crate::{AacDecoder, H264Decoder, Picture, jpeg_picture};

const RED: [u8; 3] = [230, 20, 20];
const BLUE: [u8; 3] = [20, 20, 230];
const FRAME_US: i64 = 1_000_000 / 30;

fn gpu() -> Gpu {
    Gpu::new(GpuPriority::Off).unwrap()
}

/// A BGRA texture of one color.
fn solid(device: &ID3D11Device, (w, h): (u32, u32), [r, g, b]: [u8; 3]) -> ID3D11Texture2D {
    let pixels = [b, g, r, 255].repeat((w * h) as usize);
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: w * 4,
        SysMemSlicePitch: 0,
    };
    let bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
    texture_with(
        device,
        (w, h),
        DXGI_FORMAT_B8G8R8A8_UNORM,
        D3D11_USAGE_DEFAULT,
        bind,
        0,
        Some(&data),
    )
    .unwrap()
}

/// One picture of each color, encoded by the app's hardware encoder: access units with
/// their presentation times, the first a keyframe with its parameter sets.
fn encode(gpu: &Gpu, size: (u32, u32), colors: &[[u8; 3]], first_us: i64) -> Vec<(Vec<u8>, i64)> {
    // One encoder session at a time: many at once (as parallel tests make) crash inside
    // the hardware encoder now and then, without any decoding involved.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (w, h) = size;
    let mut converter = Nv12Converter::new(gpu, w, h, w, h, 30).unwrap();
    let device = EncoderDevice {
        device: &gpu.device,
        adapter_luid: gpu.adapter_luid,
        adapter_name: &gpu.adapter_name,
    };
    let config = EncoderConfig {
        width: w,
        height: h,
        fps: 30,
        bitrate_kbps: 2_000,
        profile: H264Profile::High,
        keyframe_interval_s: 10,
        tuning: Default::default(),
    };
    // `AW_ENCODER_PROGRAM`: a plugin's encoder program in the hardware encoder's place, so
    // these tests say whether what it makes decodes to the colors that went in.
    let mut encoder: aw_encode::h264::Encoder = match std::env::var_os("AW_ENCODER_PROGRAM") {
        Some(program) => {
            let program = std::path::PathBuf::from(program);
            let spec = aw_encode::h264::ProgramSpec {
                name: "encoder program".into(),
                folder: program.parent().map(Into::into).unwrap_or_default(),
                program,
                settings: Default::default(),
                priority: "off",
                log: std::sync::Arc::new(|line| println!("program: {line}")),
            };
            aw_encode::h264::ProgramEncoder::new(&device, &config, &spec).unwrap().into()
        }
        None => HwEncoder::new(&device, &config, 0).unwrap().into(),
    };
    let ticks = 10_000_000 / 30;
    let mut stream = Vec::new();
    let mut next = 0;
    let mut draining = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "the encoder stalled");
        match encoder.poll().unwrap() {
            Some(EncoderEvent::Output(frame)) => {
                stream.push((frame.data, first_us + frame.sample_time / 10));
            }
            Some(EncoderEvent::DrainComplete) => break,
            Some(_) => {}
            None if encoder.wants_input() && next < colors.len() => {
                converter.load(&solid(&gpu.device, size, colors[next]));
                let nv12 = converter.convert().unwrap();
                encoder.submit(&nv12, next as i64 * ticks, ticks).unwrap();
                next += 1;
            }
            None if next == colors.len() && !draining => {
                encoder.begin_drain().unwrap();
                draining = true;
            }
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    // The app's shutdown order (aw_encode::h264::HwEncoder::finish).
    let wait = Duration::from_millis(500);
    gpu.wait_idle(wait);
    drop(converter);
    drop(encoder);
    gpu.wait_idle(wait);
    assert_eq!(stream.len(), colors.len());
    stream
}

/// Grey pictures of the given levels, encoded by Windows' software encoder with
/// `b_frames` B-frames between references: access units in decode order, with their
/// presentation times.
fn encode_grey(size: (u32, u32), levels: &[u8], b_frames: u32) -> Vec<(Vec<u8>, i64)> {
    let (w, h) = size;
    let mut mft = Transform::create(&CLSID_MSH264EncoderMFT, "H.264 encoder").unwrap();
    let ticks = 10_000_000 / 30;
    unsafe {
        let codec: ICodecAPI = mft.transform.cast().unwrap();
        codec
            .SetValue(
                &CODECAPI_AVEncMPVDefaultBPictureCount,
                &VARIANT::from(b_frames),
            )
            .unwrap();
        codec
            .SetValue(
                &CODECAPI_AVEncMPVGOPSize,
                &VARIANT::from(levels.len() as u32),
            )
            .unwrap();
        let output = MFCreateMediaType().unwrap();
        output
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .unwrap();
        output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).unwrap();
        output.SetUINT32(&MF_MT_AVG_BITRATE, 1_000_000).unwrap();
        output
            .SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)
            .unwrap();
        output.SetUINT64(&MF_MT_FRAME_RATE, 30 << 32 | 1).unwrap();
        output
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)
            .unwrap();
        output
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .unwrap();
        output
            .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)
            .unwrap();
        mft.transform
            .SetOutputType(mft.output_id, &output, 0)
            .unwrap();
        let input = MFCreateMediaType().unwrap();
        input
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .unwrap();
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).unwrap();
        input
            .SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)
            .unwrap();
        input.SetUINT64(&MF_MT_FRAME_RATE, 30 << 32 | 1).unwrap();
        input
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)
            .unwrap();
        input
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .unwrap();
        mft.transform.SetInputType(mft.input_id, &input, 0).unwrap();
    }
    mft.refresh().unwrap();
    mft.begin().unwrap();
    let mut stream = Vec::new();
    let take = |mft: &Transform, stream: &mut Vec<(Vec<u8>, i64)>| loop {
        match mft.output().unwrap() {
            Output::Sample(sample) => {
                let time = unsafe { sample.GetSampleTime() }.unwrap() / 10;
                stream.push((sample_bytes(&sample).unwrap(), time));
            }
            Output::NeedInput => break,
            Output::FormatChanged => panic!("the encoder changed format"),
        }
    };
    for (i, &level) in levels.iter().enumerate() {
        // Limited-range luma, neutral chroma.
        let y = 16 + (level as u32 * 219 / 255) as u8;
        let mut nv12 = vec![y; (w * h) as usize];
        nv12.extend(vec![128u8; (w * h / 2) as usize]);
        let sample = memory_sample(&nv12, i as i64 * ticks, ticks).unwrap();
        while !mft.input(&sample).unwrap() {
            take(&mft, &mut stream);
        }
        take(&mft, &mut stream);
    }
    mft.drain().unwrap();
    take(&mft, &mut stream);
    assert_eq!(stream.len(), levels.len());
    stream
}

/// A picture's pixels as tightly packed BGRA rows.
fn pixels(gpu: &Gpu, picture: &Picture) -> Vec<u8> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        picture.texture.GetDesc(&mut desc);
        assert_eq!(desc.Format, DXGI_FORMAT_B8G8R8A8_UNORM);
        assert_eq!((desc.Width, desc.Height), (picture.width, picture.height));
        let staging = crate::convert::texture(
            &gpu.device,
            (desc.Width, desc.Height),
            desc.Format,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )
        .unwrap();
        gpu.context.CopyResource(&staging, &picture.texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .unwrap();
        let row = picture.width as usize * 4;
        let mut out = Vec::with_capacity(row * picture.height as usize);
        for y in 0..picture.height as usize {
            let start = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
            out.extend_from_slice(std::slice::from_raw_parts(start, row));
        }
        gpu.context.Unmap(&staging, 0);
        out
    }
}

fn rgb_at(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let i = (y * width + x) as usize * 4;
    [pixels[i + 2], pixels[i + 1], pixels[i]]
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter()
        .zip(b)
        .all(|(x, y)| (*x as i32 - y as i32).abs() < 40)
}

/// Checks a picture is `color` in the middle and in all four corners (so the part
/// shown was cut from the decoded picture correctly).
fn assert_color(gpu: &Gpu, picture: &Picture, color: [u8; 3], what: &str) {
    let px = pixels(gpu, picture);
    let (w, h) = (picture.width, picture.height);
    for (x, y) in [
        (w / 2, h / 2),
        (1, 1),
        (w - 2, 1),
        (1, h - 2),
        (w - 2, h - 2),
    ] {
        let got = rgb_at(&px, w, x, y);
        assert!(
            near(got, color),
            "{what}: {got:?} at {x},{y}, not {color:?}"
        );
    }
}

fn decode_all(decoder: &mut H264Decoder, stream: &[(Vec<u8>, i64)]) -> (Vec<Picture>, usize) {
    let mut pictures = Vec::new();
    for (unit, time) in stream {
        pictures.extend(decoder.decode(unit, *time).unwrap());
    }
    let before_flush = pictures.len();
    pictures.extend(decoder.flush().unwrap());
    (pictures, before_flush)
}

#[test]
fn red_then_blue_pictures_come_out_in_order_and_color() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = gpu();
    let colors: Vec<[u8; 3]> = [RED; 6].into_iter().chain([BLUE; 6]).collect();
    // 360 is not a whole number of macroblocks: the decoder's pictures are taller.
    let stream = encode(&gpu, (640, 360), &colors, 0);
    assert!(
        parameter_sets(&stream[0].0).is_some(),
        "no SPS/PPS in the keyframe"
    );
    let mut decoder = H264Decoder::new(&gpu.device).unwrap();
    assert!(decoder.on_gpu(), "the GPU refused to decode");
    // Every picture is held to the end: none may be drawn over.
    let (pictures, before_flush) = decode_all(&mut decoder, &stream);
    assert_eq!(pictures.len(), colors.len());
    for (i, picture) in pictures.iter().enumerate() {
        assert_eq!((picture.width, picture.height), (640, 360));
        assert_eq!(picture.time_us, stream[i].1);
        assert_color(&gpu, picture, colors[i], &format!("picture {i}"));
    }
    // Pictures come out as they are decoded, not held back to the end.
    assert!(
        before_flush + 1 >= colors.len(),
        "only {before_flush} of {} pictures before the flush",
        colors.len()
    );
}

#[test]
fn pictures_decoded_in_memory_look_the_same() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = gpu();
    let colors: Vec<[u8; 3]> = [RED; 3].into_iter().chain([BLUE; 3]).collect();
    let stream = encode(&gpu, (640, 360), &colors, 0);
    let mut decoder = H264Decoder::open(&gpu.device, false).unwrap();
    assert!(!decoder.on_gpu());
    let (pictures, _) = decode_all(&mut decoder, &stream);
    assert_eq!(pictures.len(), colors.len());
    for (i, picture) in pictures.iter().enumerate() {
        assert_eq!((picture.width, picture.height), (640, 360));
        assert_color(&gpu, picture, colors[i], &format!("picture {i}"));
    }
}

#[test]
fn a_new_picture_size_midstream_is_followed() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = gpu();
    // Two encoder sessions back to back, as when a camera changes resolution.
    let mut stream = encode(&gpu, (640, 360), &[RED; 4], 0);
    stream.extend(encode(&gpu, (320, 240), &[BLUE; 4], 4 * FRAME_US));
    for hardware in [true, false] {
        let mut decoder = H264Decoder::open(&gpu.device, hardware).unwrap();
        let (pictures, _) = decode_all(&mut decoder, &stream);
        assert_eq!(pictures.len(), 8, "hardware {hardware}");
        for (i, picture) in pictures.iter().enumerate() {
            let (size, color) = if i < 4 {
                ((640, 360), RED)
            } else {
                ((320, 240), BLUE)
            };
            assert_eq!((picture.width, picture.height), size, "picture {i}");
            assert_eq!(picture.time_us, stream[i].1);
            assert_color(
                &gpu,
                picture,
                color,
                &format!("picture {i}, hardware {hardware}"),
            );
        }
    }
}

#[test]
fn falling_back_to_the_cpu_midstream_picks_up_at_the_next_keyframe() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = gpu();
    let first = encode(&gpu, (320, 240), &[RED; 3], 0);
    let second = encode(&gpu, (320, 240), &[BLUE; 3], 3 * FRAME_US);
    let mut decoder = H264Decoder::new(&gpu.device).unwrap();
    assert!(decoder.on_gpu());
    let mut pictures = Vec::new();
    for (unit, time) in &first {
        pictures.extend(decoder.decode(unit, *time).unwrap());
    }
    // What happens when the GPU refuses a stream partway.
    decoder.fall_back_to_software().unwrap();
    assert!(!decoder.on_gpu());
    let (rest, _) = decode_all(&mut decoder, &second);
    assert_eq!(rest.len(), 3);
    for picture in &rest {
        assert_color(&gpu, picture, BLUE, "after falling back");
    }
}

#[test]
fn b_frames_come_out_in_presentation_order() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = gpu();
    let levels: Vec<u8> = (0..16).map(|i| 30 + i * 12).collect();
    let stream = encode_grey((320, 240), &levels, 2);
    let mut times: Vec<i64> = stream.iter().map(|(_, t)| *t).collect();
    assert!(
        times.windows(2).any(|w| w[1] < w[0]),
        "the encoder made no B-frames: {times:?}"
    );
    times.sort();
    for hardware in [true, false] {
        let mut decoder = H264Decoder::open(&gpu.device, hardware).unwrap();
        let (pictures, _) = decode_all(&mut decoder, &stream);
        assert_eq!(pictures.len(), levels.len(), "hardware {hardware}");
        for (i, picture) in pictures.iter().enumerate() {
            assert_eq!(picture.time_us, times[i], "hardware {hardware}");
            let px = pixels(&gpu, picture);
            let grey = rgb_at(&px, picture.width, 160, 120)[1];
            assert!(
                (grey as i32 - levels[i] as i32).abs() < 12,
                "picture {i}: grey {grey}, not {}, hardware {hardware}",
                levels[i]
            );
        }
    }
}

#[test]
fn pictures_before_the_first_keyframe_give_nothing() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = gpu();
    let stream = encode(&gpu, (320, 240), &[RED; 4], 0);
    let mut decoder = H264Decoder::new(&gpu.device).unwrap();
    // Joining midway: deltas first.
    for (unit, time) in &stream[1..] {
        assert!(decoder.decode(unit, *time).unwrap().is_empty());
    }
    let (pictures, _) = decode_all(&mut decoder, &stream);
    assert_eq!(pictures.len(), 4);
    assert_color(&gpu, &pictures[3], RED, "after the keyframe");
}

#[test]
fn textures_are_reused_once_let_go() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = gpu();
    let stream = encode(&gpu, (320, 240), &[BLUE; 12], 0);
    let mut decoder = H264Decoder::new(&gpu.device).unwrap();
    let mut count = 0;
    for (unit, time) in &stream {
        // Each picture copied and let go at once, as the app's converter does.
        for picture in decoder.decode(unit, *time).unwrap() {
            assert_color(&gpu, &picture, BLUE, "a reused texture");
            count += 1;
        }
    }
    count += decoder.flush().unwrap().len();
    assert_eq!(count, 12);
    assert!(
        decoder.pooled() <= 2,
        "{} textures for one picture at a time",
        decoder.pooled()
    );
}

#[test]
fn garbage_gives_errors_and_the_decoder_carries_on() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = gpu();
    let stream = encode(&gpu, (320, 240), &[RED; 3], 0);
    let mut decoder = H264Decoder::new(&gpu.device).unwrap();

    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut noise = |len: usize| -> Vec<u8> {
        (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8 | 1
            })
            .collect()
    };
    // Not H.264 at all.
    assert!(decoder.decode(&noise(5000), 0).is_err());
    assert!(decoder.decode(&[], 0).is_err());
    assert!(decoder.decode(b"GET / HTTP/1.1\r\n\r\n", 0).is_err());
    // A start code and a forbidden bit.
    assert!(decoder.decode(&[0, 0, 0, 1, 0xe5, 1, 2, 3], 0).is_err());

    // A keyframe whose picture data is noise, behind real parameter sets.
    let keyframe = &stream[0].0;
    let mut damaged = Vec::new();
    for unit in nal_units(keyframe) {
        damaged.extend([0, 0, 0, 1]);
        if nal_type(unit) == NAL_IDR {
            damaged.extend(&unit[..4]);
            damaged.extend(noise(unit.len()));
        } else {
            damaged.extend(unit);
        }
    }
    let _ = decoder.decode(&damaged, 0);
    // Cut short, and with bytes knocked out: errors or odd pictures, never a crash.
    for (unit, time) in &stream {
        let _ = decoder.decode(&unit[..unit.len() / 2], *time);
        let mut knocked = unit.clone();
        for i in (40..knocked.len()).step_by(37) {
            knocked[i] ^= 0x5a;
        }
        let _ = decoder.decode(&knocked, *time);
    }
    let _ = decoder.flush();

    // The real stream still decodes.
    let (pictures, _) = decode_all(&mut decoder, &stream);
    assert_eq!(pictures.len(), 3);
    assert_color(&gpu, &pictures[2], RED, "after the garbage");
}

// Sound.

/// The CLSID of Windows' AAC encoder (not in the `windows` crate).
const AAC_ENCODER: GUID = GUID::from_u128(0x93af0c51_2275_45d2_a35b_f2ba21caed00);

/// Raw AAC frames of `pcm` (interleaved 16-bit), from Windows' AAC encoder.
fn encode_aac(rate: u32, channels: u32, pcm: &[i16]) -> Vec<Vec<u8>> {
    let mut mft = Transform::create(&AAC_ENCODER, "AAC encoder").unwrap();
    unsafe {
        let output = MFCreateMediaType().unwrap();
        output
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .unwrap();
        output.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).unwrap();
        output.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).unwrap();
        output
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)
            .unwrap();
        output
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)
            .unwrap();
        output
            .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000)
            .unwrap();
        output.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0).unwrap();
        mft.transform
            .SetOutputType(mft.output_id, &output, 0)
            .unwrap();
        let input = MFCreateMediaType().unwrap();
        input
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .unwrap();
        input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).unwrap();
        input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).unwrap();
        input
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)
            .unwrap();
        input
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)
            .unwrap();
        input
            .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 2 * channels)
            .unwrap();
        input
            .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 2 * channels * rate)
            .unwrap();
        mft.transform.SetInputType(mft.input_id, &input, 0).unwrap();
    }
    mft.refresh().unwrap();
    mft.begin().unwrap();
    let mut frames = Vec::new();
    let take = |mft: &Transform, frames: &mut Vec<Vec<u8>>| {
        while let Output::Sample(sample) = mft.output().unwrap() {
            frames.push(sample_bytes(&sample).unwrap());
        }
    };
    for chunk in pcm.chunks(1024 * channels as usize) {
        let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
        let sample = memory_sample(&bytes, 0, 0).unwrap();
        while !mft.input(&sample).unwrap() {
            take(&mft, &mut frames);
        }
        take(&mft, &mut frames);
    }
    mft.drain().unwrap();
    take(&mft, &mut frames);
    frames.retain(|f| !f.is_empty());
    frames
}

/// `seconds` of a 1 kHz tone at `level` (0 to 1), `channels` the same.
fn tone(rate: u32, channels: u32, seconds: f64, level: f32) -> Vec<i16> {
    let n = (rate as f64 * seconds) as usize;
    (0..n)
        .flat_map(|i| {
            let v = (i as f32 * 1000.0 * std::f32::consts::TAU / rate as f32).sin() * level;
            vec![(v * 32767.0) as i16; channels as usize]
        })
        .collect()
}

/// RMS level and frequency (from zero crossings) of one channel of 48 kHz stereo sound,
/// leaving out the first and last tenth (the decoder's start and end).
fn level_and_pitch(stereo: &[f32], channel: usize) -> (f32, f32) {
    let samples: Vec<f32> = stereo.iter().skip(channel).step_by(2).copied().collect();
    let cut = samples.len() / 10;
    let middle = &samples[cut..samples.len() - cut];
    let rms = (middle.iter().map(|s| s * s).sum::<f32>() / middle.len() as f32).sqrt();
    let crossings = middle
        .windows(2)
        .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
        .count();
    (rms, crossings as f32 * 48_000.0 / middle.len() as f32)
}

#[test]
fn a_1_khz_tone_comes_back_at_its_level_and_length() {
    let _mf = MediaFoundation::start().unwrap();
    let mut encoder = AacEncoder::new(192_000).unwrap();
    let mut frames = Vec::new();
    for chunk in tone(48_000, 2, 1.0, 0.25).chunks(960 * 2) {
        frames.extend(encoder.push(chunk).unwrap());
    }
    frames.extend(encoder.finish().unwrap());

    let mut decoder = AacDecoder::new(&audio_specific_config()).unwrap();
    let mut sound = Vec::new();
    for frame in &frames {
        sound.extend(decoder.decode(frame).unwrap());
    }
    // Windows' decoder leaves out one frame, the encoder's priming.
    assert_eq!(sound.len() / 2, (frames.len() - 1) * 1024);
    for channel in 0..2 {
        let (rms, pitch) = level_and_pitch(&sound, channel);
        assert!((rms - 0.25 / 2f32.sqrt()).abs() < 0.02, "level {rms}");
        assert!((pitch - 1000.0).abs() < 10.0, "pitch {pitch} Hz");
    }

    // The same frames with ADTS headers, in chunks that split frames across calls.
    let mut adts_stream = Vec::new();
    for frame in &frames {
        adts_stream.extend(adts(1, 3, 2, frame.len()));
        adts_stream.extend(frame);
    }
    let mut decoder = AacDecoder::adts().unwrap();
    let mut from_adts = Vec::new();
    for chunk in adts_stream.chunks(777) {
        from_adts.extend(decoder.decode(chunk).unwrap());
    }
    assert_eq!(from_adts, sound);
}

#[test]
fn mono_44_1_khz_becomes_48_khz_stereo() {
    let _mf = MediaFoundation::start().unwrap();
    let frames = encode_aac(44_100, 1, &tone(44_100, 1, 1.0, 0.25));
    let mut decoder = AacDecoder::new(&[0x12, 0x08]).unwrap();
    let mut sound = Vec::new();
    for frame in &frames {
        sound.extend(decoder.decode(frame).unwrap());
    }
    let expected = (frames.len() - 1) as f64 * 1024.0 * 48_000.0 / 44_100.0;
    assert!(
        (sound.len() as f64 / 2.0 - expected).abs() < 4.0,
        "{} frames, not {expected}",
        sound.len() / 2
    );
    assert!(
        sound.chunks(2).all(|lr| lr[0] == lr[1]),
        "left and right differ"
    );
    let (rms, pitch) = level_and_pitch(&sound, 0);
    assert!((rms - 0.25 / 2f32.sqrt()).abs() < 0.02, "level {rms}");
    assert!((pitch - 1000.0).abs() < 10.0, "pitch {pitch} Hz");
}

#[test]
fn garbage_sound_gives_errors_and_the_decoder_carries_on() {
    let _mf = MediaFoundation::start().unwrap();
    assert!(AacDecoder::new(&[]).is_err());
    // AAC Main.
    assert!(AacDecoder::new(&[0x09, 0x90]).is_err());

    let mut adts_decoder = AacDecoder::adts().unwrap();
    assert!(
        adts_decoder
            .decode(b"not sound at all, just some text")
            .is_err()
    );
    assert!(adts_decoder.decode(&[0xff, 0x00]).is_err());

    let frames = encode_aac(48_000, 2, &tone(48_000, 2, 0.5, 0.25));
    let mut decoder = AacDecoder::new(&audio_specific_config()).unwrap();
    assert!(decoder.decode(&[]).is_err());
    assert!(decoder.decode(&vec![0x55; 20_000]).is_err());
    // Noise as frames: errors or noise, never a crash.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    for len in [1, 7, 100, 700, 3000] {
        let noise: Vec<u8> = (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        let _ = decoder.decode(&noise);
        let _ = adts_decoder.decode(&noise);
    }
    // Real frames still decode.
    let mut sound = Vec::new();
    for frame in &frames {
        if let Ok(s) = decoder.decode(frame) {
            sound.extend(s);
        }
    }
    let (rms, _) = level_and_pitch(&sound, 0);
    assert!((rms - 0.25 / 2f32.sqrt()).abs() < 0.03, "level {rms}");
}

// Pictures.

/// A JPEG of `w` x `h`, each pixel colored by `color`, written by WIC in memory.
fn make_jpeg(w: u32, h: u32, color: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).unwrap();
        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
            .unwrap();
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .unwrap();
        let mut frame = None;
        let mut options = None;
        encoder.CreateNewFrame(&mut frame, &mut options).unwrap();
        let frame = frame.unwrap();
        frame.Initialize(options.as_ref()).unwrap();
        frame.SetSize(w, h).unwrap();
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format).unwrap();
        assert_eq!(format, GUID_WICPixelFormat24bppBGR);
        let mut bgr = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let [r, g, b] = color(x, y);
                bgr.extend([b, g, r]);
            }
        }
        frame.WritePixels(h, w * 3, &bgr).unwrap();
        frame.Commit().unwrap();
        encoder.Commit().unwrap();
        let mut len = 0u64;
        stream.Seek(0, STREAM_SEEK_END, Some(&mut len)).unwrap();
        stream.Seek(0, STREAM_SEEK_SET, None).unwrap();
        let mut jpeg = vec![0u8; len as usize];
        let mut read = 0u32;
        stream
            .Read(jpeg.as_mut_ptr().cast(), len as u32, Some(&mut read))
            .ok()
            .unwrap();
        assert_eq!(read as u64, len);
        jpeg
    }
}

#[test]
fn a_jpeg_comes_out_in_its_colors() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = gpu();
    let jpeg = make_jpeg(64, 48, |x, _| if x < 32 { RED } else { BLUE });
    let picture = jpeg_picture(&gpu.device, &jpeg, 1234).unwrap();
    assert_eq!(
        (picture.width, picture.height, picture.time_us),
        (64, 48, 1234)
    );
    let px = pixels(&gpu, &picture);
    assert!(
        near(rgb_at(&px, 64, 8, 24), RED),
        "{:?}",
        rgb_at(&px, 64, 8, 24)
    );
    assert!(
        near(rgb_at(&px, 64, 56, 24), BLUE),
        "{:?}",
        rgb_at(&px, 64, 56, 24)
    );
}

#[test]
fn damaged_jpegs_give_errors() {
    let _mf = MediaFoundation::start().unwrap();
    let gpu = gpu();
    let device = &gpu.device;
    assert!(jpeg_picture(device, &[], 0).is_err());
    assert!(jpeg_picture(device, b"\x89PNG\r\n\x1a\n0000000000", 0).is_err());
    assert!(jpeg_picture(device, &[0xff, 0xd8, 0xff, 0xd9], 0).is_err());

    let jpeg = make_jpeg(64, 48, |_, _| RED);
    // Cut short: an error or a part-grey picture, never a crash.
    for len in [3, 20, 100, jpeg.len() / 2, jpeg.len() - 2] {
        let _ = jpeg_picture(device, &jpeg[..len], 0);
    }
    // A header claiming 60000 x 60000 pixels.
    let sof = jpeg
        .windows(2)
        .position(|w| w == [0xff, 0xc0])
        .expect("no SOF0 marker");
    let mut huge = jpeg.clone();
    huge[sof + 5..sof + 9].copy_from_slice(&[0xea, 0x60, 0xea, 0x60]);
    let message = jpeg_picture(device, &huge, 0).err().unwrap().to_string();
    assert!(message.contains("60000x60000"), "{message}");
}
