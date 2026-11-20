//! A WHIP server on this PC that takes streams and prints what arrives, once a second:
//! `cargo run -p aw-transport --example whip-sink -- [127.0.0.1:47960] [stream-key]`.
//! Send to `http://<address>/whip/live`.

use std::time::Duration;

use aw_transport::whip_sink::WhipSink;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let listen = args
        .next()
        .unwrap_or_else(|| "127.0.0.1:47960".into())
        .parse()?;
    let key = args.next();
    let sink = WhipSink::start(listen, key)?;
    println!("WHIP endpoint: {}", sink.url());
    loop {
        std::thread::sleep(Duration::from_secs(1));
        println!("WHIP_SINK {}", serde_json::to_string(&sink.stats())?);
    }
}
