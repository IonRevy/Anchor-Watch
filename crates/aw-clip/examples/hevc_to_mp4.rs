//! Wraps a raw HEVC stream (a file of Annex B pictures, as `aw-encode`'s `encode_cost`
//! writes with `dump=`) into an MP4, at a given number of pictures a second: a test clip
//! like the ones the Studio records in HEVC.
//!
//! `cargo run --release -p aw-clip --example hevc_to_mp4 -- <stream> <fps> <out.mp4>`

use anyhow::{Context, Result, bail};
use aw_clip::mp4::{HevcEntry, Mp4Writer};
use aw_proto::hevc;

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
    let [_, stream, fps, out, ..] = args.as_slice() else {
        bail!("hevc_to_mp4 <stream> <fps> <out.mp4>");
    };
    let fps: u32 = fps.parse()?;
    let data = std::fs::read(stream).with_context(|| format!("{stream} could not be read"))?;
    let mut writer = Mp4Writer::create(std::path::Path::new(out))?;
    let video = writer.add_video(90_000);
    let mut entry = None;
    let units = pictures(&data);
    for unit in &units {
        let key = hevc::parameter_sets(unit);
        if let Some((vps, sps, pps)) = key.clone() {
            let about = hevc::Sps::parse(&sps)?;
            entry = Some(writer.video_entry(video, HevcEntry { vps, sps, pps, about })?);
        }
        let entry = entry.context("the stream does not start with a keyframe")?;
        writer.write_sample(video, &hevc::to_sample(unit), 90_000 / fps, key.is_some(), entry)?;
    }
    let bytes = writer.finish(units.len() as u64 * 1000 / fps as u64)?;
    println!("{} pictures, {bytes} bytes, in {out}", units.len());
    Ok(())
}
