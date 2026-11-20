//! No camera is needed: the mode choice is a pure function, and a video file goes
//! through the same reader, callback and BGRA path a camera does.

use std::path::Path;
use std::time::{Duration, Instant};

use aw_encode::mf::MediaFoundation;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8X8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::core::Interface;

use super::*;
use crate::tests::{device, middle, near, temp_video};
use crate::testvideo::{BLUE, RED, TestVideo};

fn mode(width: u32, height: u32, fps: f64, format: Format) -> Mode {
    Mode {
        width,
        height,
        fps,
        format,
    }
}

/// The best mode's size, rate and format.
fn best(modes: &[Mode], max_height: u32, fps: u32) -> (u32, u32, f64, Format) {
    let m = modes[rank_modes(modes, max_height, fps)[0]];
    (m.width, m.height, m.fps, m.format)
}

/// What a typical USB webcam offers.
fn webcam() -> Vec<Mode> {
    use Format::*;
    vec![
        mode(640, 480, 30.0, Raw),
        mode(1280, 720, 10.0, Raw),
        mode(1920, 1080, 5.0, Raw),
        mode(640, 480, 30.0, Mjpg),
        mode(1280, 720, 30.0, Mjpg),
        mode(1920, 1080, 30.0, Mjpg),
        mode(3840, 2160, 30.0, Mjpg),
    ]
}

#[test]
fn the_largest_mode_that_fits_at_the_frame_rate_is_chosen() {
    assert_eq!(best(&webcam(), 1080, 30), (1920, 1080, 30.0, Format::Mjpg));
    assert_eq!(best(&webcam(), 720, 30), (1280, 720, 30.0, Format::Mjpg));
    assert_eq!(best(&webcam(), 2160, 30), (3840, 2160, 30.0, Format::Mjpg));
}

#[test]
fn smoothness_comes_before_sharpness() {
    use Format::*;
    let modes = [mode(1920, 1080, 5.0, Raw), mode(1280, 720, 30.0, Raw)];
    assert_eq!(best(&modes, 1080, 30), (1280, 720, 30.0, Raw));
    // 60 wanted: 720p60 beats 1080p30.
    let modes = [mode(1920, 1080, 30.0, Nv12), mode(1280, 720, 60.0, Nv12)];
    assert_eq!(best(&modes, 1080, 60), (1280, 720, 60.0, Nv12));
    // 25 is close enough to 30 to keep the larger picture.
    let modes = [mode(1920, 1080, 25.0, Mjpg), mode(1280, 720, 30.0, Mjpg)];
    assert_eq!(best(&modes, 1080, 30), (1920, 1080, 25.0, Mjpg));
}

#[test]
fn a_slow_camera_still_gets_its_largest_mode() {
    use Format::*;
    let modes = [
        mode(640, 480, 15.0, Raw),
        mode(1920, 1080, 15.0, Raw),
        mode(1280, 720, 15.0, Raw),
        mode(320, 240, 10.0, Raw),
    ];
    assert_eq!(best(&modes, 1080, 30), (1920, 1080, 15.0, Raw));
}

#[test]
fn the_nearest_frame_rate_wins_at_the_same_size() {
    use Format::*;
    let modes = [
        mode(1920, 1080, 60.0, Nv12),
        mode(1920, 1080, 30.0, Nv12),
        mode(1920, 1080, 15.0, Nv12),
    ];
    assert_eq!(best(&modes, 1080, 30).2, 30.0);
    assert_eq!(best(&modes, 1080, 60).2, 60.0);
    // NTSC rates count as the round ones.
    let modes = [
        mode(1280, 720, 60.0, Nv12),
        mode(1280, 720, 30_000.0 / 1001.0, Nv12),
    ];
    assert!((best(&modes, 720, 30).2 - 29.97).abs() < 0.01);
}

#[test]
fn formats_that_need_less_decoding_win_a_tie() {
    use Format::*;
    let modes = [
        mode(1280, 720, 30.0, Other),
        mode(1280, 720, 30.0, Mjpg),
        mode(1280, 720, 30.0, Raw),
        mode(1280, 720, 30.0, Nv12),
    ];
    let order: Vec<Format> = rank_modes(&modes, 720, 30)
        .into_iter()
        .map(|i| modes[i].format)
        .collect();
    assert_eq!(order, [Nv12, Raw, Mjpg, Other]);
}

#[test]
fn a_camera_too_big_for_the_limit_gives_its_smallest_mode() {
    use Format::*;
    let modes = [mode(3840, 2160, 30.0, Mjpg), mode(2560, 1440, 30.0, Mjpg)];
    assert_eq!(best(&modes, 1080, 30), (2560, 1440, 30.0, Mjpg));
}

#[test]
fn every_mode_is_ranked_once() {
    let modes = webcam();
    for (max_height, fps) in [(480, 30), (720, 60), (1080, 30), (2160, 15), (0, 1)] {
        let mut order = rank_modes(&modes, max_height, fps);
        order.sort();
        assert_eq!(order, (0..modes.len()).collect::<Vec<_>>());
    }
    assert!(rank_modes(&[], 1080, 30).is_empty());
}

#[test]
fn camera_trouble_is_said_in_plain_words() {
    assert_eq!(plain_error(MF_E_HW_MFT_FAILED_START_STREAMING), IN_USE);
    assert_eq!(plain_error(MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED), IN_USE);
    assert_eq!(plain_error(ERROR_SHARING_VIOLATION.to_hresult()), IN_USE);
    assert_eq!(
        plain_error(MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED),
        UNPLUGGED
    );
    assert_eq!(plain_error(E_ACCESSDENIED), NOT_ALLOWED);
    let other = plain_error(E_FAIL);
    assert!(other.starts_with("the camera stopped working ("), "{other}");
}

#[test]
fn cameras_can_be_listed_from_any_thread() {
    // A fresh thread has neither COM nor Media Foundation started.
    let found = std::thread::spawn(cameras).join().unwrap().unwrap();
    for camera in &found {
        assert!(
            !camera.id.is_empty() && !camera.name.is_empty(),
            "{camera:?}"
        );
        println!("camera: {} ({})", camera.name, camera.id);
    }
    println!("{} camera(s)", found.len());
}

#[test]
fn a_camera_that_is_not_there_says_so() {
    let _mf = MediaFoundation::start().unwrap();
    let (device, _) = device();
    let id = r"\\?\usb#vid_0000&pid_0000&mi_00#0&00000000&0&0000#{e5323777-f976-4f5b-9b55-b94699c46e44}\global";
    let error = CameraReader::open(id, &device, 1080, 30)
        .err()
        .expect("no such camera");
    assert_eq!(
        format!("{error:#}"),
        "that camera is not connected any more"
    );
}

/// A media source for a file, as a camera's would be.
fn file_source(path: &Path) -> IMFMediaSource {
    unsafe {
        let resolver = MFCreateSourceResolver().unwrap();
        let mut kind = MF_OBJECT_INVALID;
        let mut object = None;
        resolver
            .CreateObjectFromURL(
                &HSTRING::from(path.as_os_str()),
                MF_RESOLUTION_MEDIASOURCE.0 as u32,
                None,
                &mut kind,
                &mut object,
            )
            .unwrap();
        object.unwrap().cast().unwrap()
    }
}

/// Waits up to `timeout` for `done`.
fn eventually(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    done()
}

#[test]
fn a_video_file_comes_through_the_camera_path_as_bgra_on_our_device() {
    let _mf = MediaFoundation::start().unwrap();
    let spec = TestVideo {
        length: Duration::from_secs(4),
        ..TestVideo::default()
    };
    let path = temp_video("camera-path", &spec);
    let (device, context) = device();
    let mut camera = CameraReader::from_source(file_source(&path), &device, 1080, 30).unwrap();
    assert_eq!(camera.size(), (640, 360));

    // The reader goes through the file as fast as it decodes, keeping the newest picture.
    let mut frames = Vec::new();
    let mut last_time = None;
    let mut picked_up = 0;
    let ended = eventually(Duration::from_secs(20), || {
        if let Some(frame) = camera.newest_frame().unwrap() {
            if let Some(last) = last_time {
                assert!(frame.time > last, "newer pictures only");
            }
            last_time = Some(frame.time);
            picked_up += 1;
            frames.push(frame);
            // Holding a few pictures must not stall the reader.
            if frames.len() > 3 {
                frames.remove(0);
            }
        }
        camera.is_lost()
    });
    let _ = std::fs::remove_file(&path);
    assert!(ended, "the end of the file was never reached");
    assert_eq!(camera.shared.lock().lost.as_deref(), Some(STOPPED));
    let arrived = camera.shared.lock().pictures;
    println!("{picked_up} of {arrived} pictures picked up, the last at {last_time:?}");
    assert!(
        (118..=122).contains(&arrived),
        "4 s at 30 fps: {arrived} pictures"
    );

    let frame = frames.last().expect("at least one picture");
    assert_eq!((frame.width, frame.height), (640, 360));
    let color = middle(&device, &context, frame);
    let want = spec.color_at(frame.time);
    assert!(near(color, want), "{color:?} at {:?}", frame.time);
    assert!(near(color, RED) || near(color, BLUE));
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        frame.texture.GetDesc(&mut desc);
        assert!(
            desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM || desc.Format == DXGI_FORMAT_B8G8R8X8_UNORM,
            "{:?}",
            desc.Format
        );
        assert_eq!(frame.texture.GetDevice().unwrap(), device, "on our device");
    }

    // Lost means quiet: whatever was left is handed out once, then nothing.
    let _ = camera.newest_frame().unwrap();
    assert!(camera.newest_frame().unwrap().is_none());
    drop(frames);
    drop(camera);
}

/// One pixel of a texture, as BGRA.
fn pixel(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    x: u32,
    y: u32,
) -> [u8; 4] {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..desc
        };
        let mut staging = None;
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .unwrap();
        let staging = staging.unwrap();
        context.CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .unwrap();
        let offset = y as usize * mapped.RowPitch as usize + x as usize * 4;
        let p = std::slice::from_raw_parts(mapped.pData.cast::<u8>().add(offset), 4);
        let bgra = [p[0], p[1], p[2], p[3]];
        context.Unmap(&staging, 0);
        bgra
    }
}

const RED_BGRA: [u8; 4] = [0, 0, 255, 255];
const BLUE_BGRA: [u8; 4] = [255, 0, 0, 255];

/// Fills a picture of `width` x 4 with red rows on top and blue below, rows `pitch`
/// apart from `first` (the top row).
unsafe fn paint(first: *mut u8, pitch: i32, width: u32) {
    for y in 0..4 {
        let color = if y < 2 { RED_BGRA } else { BLUE_BGRA };
        for x in 0..width as usize {
            unsafe {
                let p = first.offset(y * pitch as isize).add(x * 4);
                std::ptr::copy_nonoverlapping(color.as_ptr(), p, 4);
            }
        }
    }
}

#[test]
fn a_picture_in_memory_is_put_on_the_gpu_the_right_way_up() {
    let _mf = MediaFoundation::start().unwrap();
    let (device, context) = device();
    let check = |texture: &ID3D11Texture2D| {
        assert_eq!(pixel(&device, &context, texture, 0, 0), RED_BGRA);
        assert_eq!(pixel(&device, &context, texture, 7, 3), BLUE_BGRA);
    };
    unsafe {
        // Buffers that know their row layout, either way up. D3DFMT_A8R8G8B8 is 21.
        for bottom_up in [false, true] {
            let buffer = MFCreate2DMediaBuffer(8, 4, 21, bottom_up).unwrap();
            let two_d: IMF2DBuffer = buffer.cast().unwrap();
            let mut first = std::ptr::null_mut();
            let mut pitch = 0;
            two_d.Lock2D(&mut first, &mut pitch).unwrap();
            assert_eq!(pitch < 0, bottom_up);
            paint(first, pitch, 8);
            two_d.Unlock2D().unwrap();
            check(&upload(&device, &buffer, (8, 4), 32).unwrap());
        }
        // A plain buffer whose type says its rows run bottom to top.
        let buffer = MFCreateMemoryBuffer(8 * 4 * 4).unwrap();
        let mut start = std::ptr::null_mut();
        buffer.Lock(&mut start, None, None).unwrap();
        paint(start.add(3 * 32), -32, 8);
        buffer.Unlock().unwrap();
        buffer.SetCurrentLength(8 * 4 * 4).unwrap();
        check(&upload(&device, &buffer, (8, 4), -32).unwrap());

        // Too little picture for its size is refused, not read past.
        let short = MFCreateMemoryBuffer(16).unwrap();
        short.SetCurrentLength(16).unwrap();
        let error = upload(&device, &short, (8, 4), 32).err().unwrap();
        assert_eq!(
            error.to_string(),
            "the camera sent a picture of the wrong size"
        );
    }
}

/// Not a test of ours: times, on a real camera, how long Media Foundation takes to set a
/// mode with different reader settings. `cargo test -p aw-file camera_mode_timings -- --ignored --nocapture`
#[test]
#[ignore = "opens the first camera; run by hand to time it"]
fn camera_mode_timings() {
    let _mf = MediaFoundation::start().unwrap();
    let Some(camera) = cameras().unwrap().into_iter().next() else {
        println!("no camera");
        return;
    };
    println!("{}", camera.name);
    let (device, _) = device();
    let source = || unsafe {
        let a = attributes(2).unwrap();
        a.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )
        .unwrap();
        a.SetString(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
            &HSTRING::from(camera.id.as_str()),
        )
        .unwrap();
        MFCreateDeviceSource(&a).unwrap()
    };
    // (name, D3D manager, advanced processing, plain processing, low latency, hardware transforms)
    let setups = [
        (
            "GPU + advanced + hardware transforms",
            true,
            true,
            false,
            true,
            true,
        ),
        ("the same, no low latency", true, true, false, false, true),
        (
            "as the app does: GPU + advanced",
            true,
            true,
            false,
            true,
            false,
        ),
        ("no GPU, plain processing", false, false, true, true, false),
        (
            "no GPU, no processing (NV12 out)",
            false,
            false,
            false,
            true,
            false,
        ),
    ];
    for (name, gpu, advanced, plain, low, hardware) in setups {
        let src = source();
        let (reader, _manager) = unsafe {
            let a = attributes(6).unwrap();
            let mut manager = None;
            if gpu {
                let mut token = 0u32;
                MFCreateDXGIDeviceManager(&mut token, &mut manager).unwrap();
                let m = manager.as_ref().unwrap();
                m.ResetDevice(&device, token).unwrap();
                a.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, m).unwrap();
            }
            if hardware {
                a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
                    .unwrap();
            }
            if advanced {
                a.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
                    .unwrap();
            }
            if plain {
                a.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                    .unwrap();
            }
            if low {
                a.SetUINT32(&MF_LOW_LATENCY, 1).unwrap();
            }
            (
                MFCreateSourceReaderFromMediaSource(&src, &a).unwrap(),
                manager,
            )
        };
        select_only(&reader, FIRST_VIDEO).unwrap();
        let offered: Vec<(IMFMediaType, Mode)> = (0..)
            .map_while(|i| unsafe { reader.GetNativeMediaType(FIRST_VIDEO, i) }.ok())
            .filter_map(|t| Mode::of(&t).map(|m| (t, m)))
            .collect();
        let modes: Vec<Mode> = offered.iter().map(|(_, m)| *m).collect();
        let pick = rank_modes(&modes, 720, 60)[0];
        let m = modes[pick];
        let t = Instant::now();
        let native = unsafe { reader.SetCurrentMediaType(FIRST_VIDEO, None, &offered[pick].0) };
        let native_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let out = if advanced || plain {
            let wanted = if plain {
                let rgb = unsafe { MFCreateMediaType().unwrap() };
                unsafe {
                    rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
                    rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).unwrap();
                }
                rgb
            } else {
                bgra_type((m.width, m.height)).unwrap()
            };
            unsafe { reader.SetCurrentMediaType(FIRST_VIDEO, None, &wanted) }
        } else {
            Ok(())
        };
        let out_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let mut flags = 0u32;
        let mut sample = None;
        let mut first = None;
        for _ in 0..200 {
            let read = unsafe {
                reader.ReadSample(
                    FIRST_VIDEO,
                    0,
                    None,
                    Some(&mut flags),
                    None,
                    Some(&mut sample),
                )
            };
            if read.is_err() || sample.is_some() {
                first = Some((read.is_ok(), t.elapsed().as_millis()));
                break;
            }
        }
        println!(
            "{name}: {}x{}@{:.0} {:?}: native {native:?} in {native_ms} ms, output {out:?} in {out_ms} ms, first picture {first:?}",
            m.width, m.height, m.fps, m.format
        );
        drop(reader);
        unsafe {
            let _ = src.Shutdown();
        }
        std::thread::sleep(Duration::from_millis(800));
    }
}
