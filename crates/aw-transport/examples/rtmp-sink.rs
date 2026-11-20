//! An RTMP server on this PC that takes streams and prints what arrives, once a second:
//! `cargo run -p aw-transport --example rtmp-sink -- [127.0.0.1:1935] [stream-key]
//! [--record clip.mp4]`. Publish to `rtmp://<address>/live` with the key. With
//! `--record`, each session that ends is written as an MP4 (H.264 and AAC as they came),
//! so a player or `aw-clip`'s probe can check it plays.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use aw_clip::h264;
use aw_clip::mp4::{AudioConfig, AvcEntry, Mp4Writer};
use aw_transport::rtmp_sink::{Recording, RtmpSink};

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let record = args
        .iter()
        .position(|a| a == "--record")
        .map(|i| PathBuf::from(args.drain(i..i + 2).nth(1).expect("--record <file.mp4>")));
    let mut args = args.into_iter();
    let listen = args
        .next()
        .unwrap_or_else(|| "127.0.0.1:1935".into())
        .parse()?;
    let key = args.next();
    let sink = RtmpSink::start(listen, key, record.is_some())?;
    println!("RTMP server: {}", sink.url());
    let mut written = 0;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let stats = sink.stats();
        println!("RTMP_SINK {}", serde_json::to_string(&stats)?);
        if let (Some(path), Some(recording)) = (&record, sink.recording())
            && stats.sessions > written
            && !recording.video.is_empty()
        {
            written = stats.sessions;
            write_mp4(path, &recording)?;
            println!("RTMP_RECORDED {}", path.display());
        }
    }
}

/// The session as an MP4: the pictures (already length-prefixed) and the AAC frames.
fn write_mp4(path: &Path, r: &Recording) -> Result<()> {
    let mut mp4 = Mp4Writer::create(path)?;
    let video = mp4.add_video(1000);
    let (width, height) = h264::picture_size(&r.sps)?;
    let entry = mp4.video_entry(
        video,
        AvcEntry {
            sps: r.sps.clone(),
            pps: r.pps.clone(),
            width,
            height,
        },
    )?;
    let audio = mp4.add_audio(AudioConfig {
        name: "Mix".into(),
        sample_rate: 48_000,
        channels: 2,
        specific_config: r.audio_config.clone(),
        bitrate: 128_000,
    });
    // Start at the first keyframe.
    let first = r.video.iter().position(|(_, key, _)| *key).unwrap_or(0);
    let pictures = &r.video[first..];
    for (i, (ms, key, data)) in pictures.iter().enumerate() {
        let next = pictures.get(i + 1).map_or(ms + 16, |(n, _, _)| *n);
        mp4.write_sample(video, data, next.saturating_sub(*ms).max(1), *key, entry)?;
    }
    for (_, frame) in &r.audio {
        mp4.write_sample(audio, frame, 1024, true, 1)?;
    }
    let duration = pictures.last().map_or(0, |(ms, _, _)| ms - pictures[0].0) as u64;
    mp4.finish(duration)?;
    Ok(())
}
