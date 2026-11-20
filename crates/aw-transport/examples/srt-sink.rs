//! An SRT listener on this PC that takes streams and prints what arrives, once a second:
//! `cargo run -p aw-transport --example srt-sink -- [127.0.0.1:9000] [--stream-id ID]
//! [--passphrase P] [--record stream.ts]`. Send to `srt://<address>`. With `--record`,
//! the transport stream of the latest session is written out as it comes, for a player
//! or `aw-clip`'s probe.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use aw_transport::srt_sink::{SrtSink, SrtSinkOptions};

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .map(|i| args.drain(i..i + 2).nth(1).unwrap_or_default())
    };
    let stream_id = take("--stream-id");
    let passphrase = take("--passphrase");
    let record = take("--record").map(PathBuf::from);
    let listen = args
        .first()
        .cloned()
        .unwrap_or_else(|| "127.0.0.1:9000".into())
        .parse()?;
    let sink = SrtSink::start(
        listen,
        SrtSinkOptions {
            stream_id,
            passphrase,
            drop_every: None,
            record: record.is_some(),
        },
    )?;
    println!("SRT listener: {}", sink.url());
    loop {
        std::thread::sleep(Duration::from_secs(1));
        println!("SRT_SINK {}", serde_json::to_string(&sink.stats())?);
        if let Some(path) = &record {
            let ts = sink.recording();
            if !ts.is_empty() {
                std::fs::write(path, ts)?;
            }
        }
    }
}
