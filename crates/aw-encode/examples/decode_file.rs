//! Decodes an HEVC stream (a file of Annex B pictures, as `encode_cost`'s `dump=` writes
//! one) with a plugin's decoder program, the way the app does: pictures are lent on the
//! graphics card and each one decoded is read where the program put it. Prints how many
//! came out and what the first one looks like.
//!
//! `cargo run --release -p aw-encode --example decode_file -- <program> <file> <width> <height> [pictures]`

use anyhow::{Context, Result, bail};
use aw_capture::gpu::{Gpu, GpuPriority};
use aw_encode::h264::{EncoderDevice, ProgramSpec};
use aw_encode::program_decoder::ProgramDecoder;
use windows::Win32::Graphics::Direct3D11::{D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};

/// Where each picture of an HEVC stream starts: at its parameter sets, or at a slice that
/// is the first of its picture.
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
            if (header && in_picture) || (first_slice && in_picture) || starts.is_empty() {
                starts.push(begin);
                in_picture = false;
            }
            if first_slice {
                in_picture = true;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    starts.iter().enumerate().map(|(n, &at)| &data[at..starts.get(n + 1).copied().unwrap_or(data.len())]).collect()
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, program, file, width, height, ..] = args.as_slice() else {
        bail!("decode_file <program> <file> <width> <height> [pictures]");
    };
    let (width, height): (u32, u32) = (width.parse()?, height.parse()?);
    let most: usize = args.get(5).and_then(|n| n.parse().ok()).unwrap_or(usize::MAX);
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
    let mut decoder = ProgramDecoder::new(&device, &spec, "hevc", width, height)?;
    println!("opened {}x{}", decoder.width, decoder.height);

    // A picture read back to memory, to look at.
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging: Option<ID3D11Texture2D> = None;
    unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut staging))? };
    let staging = staging.context("no picture to read into")?;

    let units = pictures(&data);
    println!("{} encoded pictures in the file", units.len());
    let begun = std::time::Instant::now();
    let (mut out, mut looked) = (0usize, false);
    for (n, unit) in units.iter().take(most).enumerate() {
        out += decoder.decode(unit, n as i64, |picture, time| {
            if !looked {
                looked = true;
                unsafe {
                    gpu.context.CopyResource(&staging, picture);
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    gpu.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                    let pitch = mapped.RowPitch as usize;
                    let rows: Vec<u64> = (0..height as usize)
                        .map(|row| std::slice::from_raw_parts((mapped.pData as *const u8).add(row * pitch), width as usize).iter().map(|&b| b as u64).sum())
                        .collect();
                    // The color rows lie after the brightness rows.
                    let color = std::slice::from_raw_parts((mapped.pData as *const u8).add(height as usize * pitch), width as usize);
                    let color_mean = color.iter().map(|&b| b as u64).sum::<u64>() / width as u64;
                    gpu.context.Unmap(&staging, 0);
                    println!(
                        "first picture (time {time}): {} bright on average, {} of its {height} rows differ from the top one, its first color row averages {color_mean}",
                        rows.iter().sum::<u64>() / (width as u64 * height as u64),
                        rows.iter().filter(|&&r| r != rows[0]).count()
                    );
                }
            }
            Ok(())
        })?;
    }
    let ms = begun.elapsed().as_secs_f64() * 1000.0;
    println!("{out} pictures decoded in {ms:.0} ms ({:.1} ms each)", ms / out.max(1) as f64);
    Ok(())
}
