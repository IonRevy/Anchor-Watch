//! What capturing a monitor costs the graphics card, the way a shared screen runs it:
//! the primary monitor captured, converted to 1920x1080 NV12 at a frame rate, for some
//! seconds. Pictures are taken only when one is due and read straight from the capture.
//! Prints how many were taken and converted. Run it with the GPU engine counters sampled
//! for its process alongside.
//!
//! `cargo run --release -p aw-capture --example capture_cost -- [seconds] [fps] [dxgi|wgc]`

use std::time::{Duration, Instant};

use anyhow::Result;
use aw_capture::capture::{Capture, CaptureOptions, Method, Target};
use aw_capture::gpu::{Gpu, GpuPriority};
use aw_capture::nv12::{Nv12Converter, ScaleQuality};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let seconds: u64 = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(30);
    let fps: u32 = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(60);
    let method = if args.get(3).is_some_and(|a| a == "wgc") { Method::Wgc } else { Method::Dxgi };

    let gpu = Gpu::new(GpuPriority::Realtime)?;
    let mut capture = Capture::open(&gpu, Target::Monitor(None), CaptureOptions { fps, method, outline: false })?;
    let mut converter = Nv12Converter::with_quality(
        &gpu,
        capture.width,
        capture.height,
        1920,
        1080,
        fps,
        ScaleQuality::Fastest,
    )?;
    println!(
        "pid {} capturing {}x{} by {} for {seconds} s at {fps} fps",
        std::process::id(),
        capture.width,
        capture.height,
        capture.way()
    );

    let interval = Duration::from_secs(1) / fps;
    let begun = Instant::now();
    let mut next = begun;
    let (mut taken, mut converted) = (0u32, 0u32);
    let mut have = false;
    while begun.elapsed() < Duration::from_secs(seconds) {
        let now = Instant::now();
        if now >= next {
            // As the share pipeline does: a picture is taken only when one is due.
            if let Some(frame) = capture.take()? {
                converter.load_direct(&frame.texture, frame.content_width, frame.content_height)?;
                taken += 1;
                have = true;
            }
            if have {
                let _nv12 = converter.convert()?;
                converted += 1;
            }
            next += interval;
            if now > next + interval {
                next = now + interval;
            }
        }
        if !have {
            capture.wait(Duration::from_millis(100));
            continue;
        }
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    let secs = begun.elapsed().as_secs_f64();
    println!(
        "taken {taken} ({:.1}/s), converted {converted} ({:.1}/s)",
        taken as f64 / secs,
        converted as f64 / secs
    );
    capture.stop();
    gpu.wait_idle(Duration::from_millis(500));
    Ok(())
}
