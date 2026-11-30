//! Shows an HEVC stream (a file of Annex B pictures) in a window of its own, the way the
//! app shows one it decodes itself: a plugin's decoder program decodes each picture and a
//! video surface (`aw_capture::surface`) draws it. Plays the file over and over for some
//! seconds, then saves a picture of the window as a JPEG.
//!
//! `cargo run --release -p aw-encode --example surface_show -- <program> <file> <width> <height> <seconds> <jpeg out>`

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use aw_capture::gpu::{Gpu, GpuPriority};
use aw_capture::surface::{self, Surface};
use aw_encode::h264::{EncoderDevice, ProgramSpec};
use aw_encode::program_decoder::ProgramDecoder;

/// Where each picture of an HEVC stream starts.
fn pictures(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut in_picture = false;
    let mut i = 0;
    while i + 5 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let kind = (data[i + 3] >> 1) & 0x3f;
            let begin = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            let first_slice = kind <= 21 && data[i + 5] & 0x80 != 0;
            let header = (32..=35).contains(&kind) || kind == 39;
            if ((header || first_slice) && in_picture) || starts.is_empty() {
                starts.push(begin);
                in_picture = false;
            }
            in_picture |= first_slice;
            i += 3;
        } else {
            i += 1;
        }
    }
    starts.iter().enumerate().map(|(n, &at)| &data[at..starts.get(n + 1).copied().unwrap_or(data.len())]).collect()
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, program, file, width, height, seconds, out, ..] = args.as_slice() else {
        bail!("surface_show <program> <file> <width> <height> <seconds> <jpeg out>");
    };
    let (width, height): (u32, u32) = (width.parse()?, height.parse()?);
    let data = std::fs::read(file).with_context(|| format!("{file} could not be read"))?;
    let gpu = Gpu::new(GpuPriority::Off)?;
    let device = EncoderDevice { device: &gpu.device, adapter_luid: gpu.adapter_luid, adapter_name: &gpu.adapter_name };
    let program = std::path::PathBuf::from(program);
    let spec = ProgramSpec {
        name: "decoder program".into(),
        folder: program.parent().map(Into::into).unwrap_or_default(),
        program,
        settings: Default::default(),
        priority: "off",
        log: std::sync::Arc::new(|line| println!("  program: {line}")),
    };
    // A window wider than the picture's shape, so the fit can be seen.
    let parent = surface::testing::parent_window(900, 420)?;
    let window = surface::make_window(parent)?;
    surface::place_window(window, 20, 20, 820, 320, true);
    let mut shown = Surface::new(&gpu, window)?;
    let units = pictures(&data);
    let until = Instant::now() + Duration::from_secs(seconds.parse()?);
    let (mut drawn, mut round) = (0u32, 0);
    let begun = Instant::now();
    'play: loop {
        let mut decoder = ProgramDecoder::new(&device, &spec, "hevc", width, height)?;
        for (n, unit) in units.iter().enumerate() {
            decoder.decode(unit, n as i64, |picture, _| {
                drawn += 1;
                shown.draw(picture, width, height)
            })?;
            surface::testing::pump();
            std::thread::sleep(Duration::from_millis(12));
            if Instant::now() >= until {
                break 'play;
            }
        }
        round += 1;
    }
    println!("{drawn} pictures drawn in {:.1} s ({round} times through the file)", begun.elapsed().as_secs_f64());
    // A picture of the test window as the screen has it.
    std::fs::write(out, aw_capture::snapshot::window(parent)?)?;
    println!("a picture of the window is in {out}");
    surface::close_window(window);
    Ok(())
}
