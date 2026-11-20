//! Made-up stream events from a file, for trying the chat panel, plugins and totals
//! without an account or a live stream. Debug builds of the app replay the file named in
//! `AW_FAKE_EVENTS`; nothing in a release build reads it.
//!
//! One JSON object a line. `after_ms` waits that long first (default 0), `repeat` plays
//! the line that many times; the rest is a [`StreamEvent`], where `own` and `time` may be
//! left out. Empty lines and lines starting with `#` are skipped.
//!
//! ```text
//! {"after_ms": 500, "service": "twitch", "event": {"kind": "chat", "id": "1",
//!   "author": {"name": "Ada"}, "fragments": [{"kind": "text", "text": "!hype"}], "text": "!hype"}}
//! ```

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::event::{Bus, Event, StreamEvent, now_ms};
use crate::Service;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    #[serde(default)]
    after_ms: u64,
    #[serde(default)]
    repeat: Option<u32>,
    service: Service,
    #[serde(default)]
    own: bool,
    event: Event,
}

/// Reads a file of events: each with how long to wait before it.
pub fn read(text: &str) -> Result<Vec<(Duration, StreamEvent)>> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let one: Line =
            serde_json::from_str(line).with_context(|| format!("line {} is not an event", n + 1))?;
        for _ in 0..one.repeat.unwrap_or(1).min(10_000) {
            out.push((
                Duration::from_millis(one.after_ms.min(3_600_000)),
                StreamEvent {
                    service: one.service,
                    own: one.own,
                    time: 0,
                    event: one.event.clone(),
                },
            ));
        }
    }
    Ok(out)
}

/// Plays a file's events onto the bus in their time, until done or `stop` is set.
pub fn replay(path: &Path, bus: &Bus, stop: &AtomicBool) -> Result<usize> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("could not read {}", path.display()))?;
    let events = read(&text)?;
    let count = events.len();
    for (wait, mut event) in events {
        let wake = Instant::now() + wait;
        while Instant::now() < wake {
            if stop.load(Ordering::Relaxed) {
                return Ok(count);
            }
            thread::sleep(Duration::from_millis(20).min(wait));
        }
        event.time = now_ms();
        bus.publish(event);
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_of_events_is_read_and_played() {
        let text = r##"
# two chat lines and some bits
{"service": "twitch", "event": {"kind": "chat", "id": "1", "author": {"name": "Ada"}, "fragments": [{"kind": "text", "text": "!hype"}], "text": "!hype"}}
{"after_ms": 30, "repeat": 2, "service": "kick", "event": {"kind": "follow", "author": {"name": "Bo"}}}

{"after_ms": 1, "service": "twitch", "event": {"kind": "money", "author": {"name": "Cy"}, "unit": "BITS", "micros": 100000000}}
"##;
        let events = read(text).unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!(events[1].0, Duration::from_millis(30));
        assert!(matches!(events[3].1.event, Event::Money { .. }));

        let dir = std::env::temp_dir().join(format!("aw-fake-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("events.jsonl");
        std::fs::write(&path, text).unwrap();
        let bus = Bus::default();
        let reader = bus.subscribe();
        let started = Instant::now();
        assert_eq!(replay(&path, &bus, &AtomicBool::new(false)).unwrap(), 4);
        assert!(started.elapsed() >= Duration::from_millis(60));
        let got: Vec<_> = reader.try_iter().collect();
        assert_eq!(got.len(), 4);
        assert!(got.iter().all(|e| e.time > 0));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_bad_line_is_named() {
        let error = read("{\"service\": \"twitch\"}").unwrap_err();
        assert!(format!("{error:#}").contains("line 1"), "{error:#}");
        assert!(read("{\"service\": \"mixer\", \"event\": {\"kind\": \"raid\", \"from\": \"x\", \"viewers\": 1}}").is_err());
        assert!(read("{\"service\": \"kick\", \"evnt\": 1, \"event\": {\"kind\": \"raid\", \"from\": \"x\", \"viewers\": 1}}").is_err());
    }
}
