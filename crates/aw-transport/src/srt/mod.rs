//! Sending the stream over SRT (Secure Reliable Transport): to MediaMTX, SRS, OBS, vMix,
//! Haivision, and services that take SRT, or to a receiver that connects to this PC.
//!
//! SRT is UDP with retransmission inside a latency budget, here in live mode carrying an
//! MPEG transport stream (`ts`), as every SRT sender does. The output is the caller by
//! default (`srt://server:port`); with `mode=listener` (or no server: `srt://:9000`) it
//! waits for a receiver to connect instead, one at a time. A stream ID (which servers use
//! to pick the stream, e.g. MediaMTX's `publish:path`) and a passphrase (AES encryption)
//! come from the address's query or from their own fields. Everything is written here,
//! after libsrt's behaviour on the wire: no libsrt to ship.

pub(crate) mod conn;
pub(crate) mod crypto;
pub(crate) mod packet;

use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};

use self::conn::{BACKLOG, Options, Sender};
use self::packet::MAX_PAYLOAD;
use crate::host::{AudioFrame, VideoFrame};
use crate::output::{Failure, Gate, Link, Media, Meter, OutputState, Shared, discard, next_media};
use crate::rtc;
use crate::ts::TsMuxer;

/// libsrt's default latency.
const DEFAULT_LATENCY_MS: u16 = 120;

/// Where to send: `srt://server:port`, with `?streamid=`, `passphrase=`, `latency=`
/// (ms), `pbkeylen=` and `mode=listener` as other SRT senders take them; the stream ID
/// and passphrase can also come on their own (they win over the address's).
#[derive(Debug, Clone)]
pub struct SrtConfig {
    pub url: String,
    pub stream_id: Option<String>,
    pub passphrase: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mode {
    Caller { host: String, port: u16 },
    Listener { ip: Option<IpAddr>, port: u16 },
}

#[derive(Debug, Clone)]
pub(crate) struct Target {
    pub(crate) mode: Mode,
    pub(crate) options: Options,
}

impl Target {
    pub(crate) fn parse(config: &SrtConfig) -> Result<Self> {
        let url = config.url.trim();
        if !url.to_ascii_lowercase().starts_with("srt://") {
            bail!("an SRT address starts with srt://");
        }
        let rest = &url[6..];
        let (authority, query) = rest.split_once('?').unwrap_or((rest, ""));
        let authority = authority.trim_end_matches('/');
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (host, after) = v6
                .split_once(']')
                .ok_or_else(|| anyhow!("the address's IPv6 server has no closing bracket"))?;
            (host, after.strip_prefix(':').unwrap_or(""))
        } else {
            authority.rsplit_once(':').unwrap_or((authority, ""))
        };
        if port.is_empty() {
            bail!("the address needs a port, as in srt://server:9000");
        }
        let port: u16 = port
            .parse()
            .map_err(|_| anyhow!("\"{port}\" is not a port number"))?;
        let mut options = Options {
            passphrase: None,
            key_len: 16,
            latency_ms: DEFAULT_LATENCY_MS,
            stream_id: None,
        };
        let mut listener = host.is_empty() || host == "@";
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let v = percent_decode(v);
            match k.to_ascii_lowercase().as_str() {
                "streamid" => options.stream_id = Some(v),
                "passphrase" => options.passphrase = Some(v),
                "latency" => {
                    let n: u64 = v
                        .parse()
                        .map_err(|_| anyhow!("latency \"{v}\" is not a number"))?;
                    // ffmpeg (and OBS) give microseconds, libsrt's tools milliseconds.
                    let ms = if n > 60_000 { n / 1000 } else { n };
                    options.latency_ms = ms.clamp(20, 8000) as u16;
                }
                "pbkeylen" => {
                    options.key_len = match v.as_str() {
                        "0" | "16" => 16,
                        "24" => 24,
                        "32" => 32,
                        _ => bail!("pbkeylen is 16, 24 or 32"),
                    }
                }
                "mode" => match v.to_ascii_lowercase().as_str() {
                    "listener" | "server" => listener = true,
                    "caller" | "client" => listener = false,
                    _ => bail!("mode is caller or listener"),
                },
                _ => {}
            }
        }
        if let Some(id) = config.stream_id.as_deref().filter(|s| !s.trim().is_empty()) {
            options.stream_id = Some(id.trim().to_string());
        }
        if let Some(p) = config.passphrase.as_deref().filter(|s| !s.is_empty()) {
            options.passphrase = Some(p.to_string());
        }
        options.passphrase = options.passphrase.filter(|p| !p.is_empty());
        if let Some(p) = &options.passphrase
            && !(10..=79).contains(&p.chars().count())
        {
            bail!("an SRT passphrase is 10 to 79 characters long");
        }
        if options.stream_id.as_ref().is_some_and(|s| s.len() > 512) {
            bail!("an SRT stream ID is at most 512 characters long");
        }
        let mode = if listener {
            let ip = match host {
                "" | "@" => None,
                h => Some(h.parse().map_err(|_| {
                    anyhow!("to wait for receivers, give this PC's address or none")
                })?),
            };
            Mode::Listener { ip, port }
        } else {
            Mode::Caller {
                host: host.to_string(),
                port,
            }
        };
        Ok(Self { mode, options })
    }

    /// The server's name, for people.
    pub(crate) fn display(&self) -> String {
        match &self.mode {
            Mode::Caller { host, port } if host.contains(':') => format!("[{host}]:{port}"),
            Mode::Caller { host, port } => format!("{host}:{port}"),
            Mode::Listener { port, .. } => format!("a receiver on port {port}"),
        }
    }
}

pub(crate) fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) struct Session {
    sender: Sender,
    mux: TsMuxer,
    listener: bool,
    started: Instant,
    /// (first RTP time, its time in 90 kHz) of the sound.
    audio_base: Option<(u64, u64)>,
    gate: Gate,
    meter: Meter,
}

impl Session {
    pub(crate) fn open(
        target: &Target,
        rx: &Receiver<Media>,
        stop: &AtomicBool,
        shared: &Shared,
    ) -> Result<Self, Failure> {
        let retry = |e: std::io::Error| Failure::Retry(e.to_string());
        let connected = match &target.mode {
            Mode::Caller { host, port } => {
                let peer = (host.as_str(), *port)
                    .to_socket_addrs()
                    .ok()
                    .and_then(|mut a| {
                        let all: Vec<_> = a.by_ref().collect();
                        all.iter().find(|a| a.is_ipv4()).or(all.first()).copied()
                    })
                    .ok_or_else(|| Failure::Retry(format!("could not find {host}")))?;
                let local: IpAddr = if peer.is_ipv4() {
                    rtc::route_to(peer).unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
                } else {
                    "::".parse().unwrap()
                };
                let socket = UdpSocket::bind((local, 0)).map_err(retry)?;
                socket
                    .set_read_timeout(Some(Duration::from_millis(50)))
                    .map_err(retry)?;
                conn::call(socket, peer, &target.options, stop)?
            }
            Mode::Listener { ip, port } => {
                let ip = ip.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
                let socket = UdpSocket::bind(SocketAddr::new(ip, *port))
                    .map_err(|e| Failure::Retry(format!("could not open port {port}: {e}")))?;
                socket
                    .set_read_timeout(Some(Duration::from_millis(50)))
                    .map_err(retry)?;
                shared.set_state(OutputState::Listening { port: *port });
                let mut idle = || discard(rx);
                conn::accept(socket, &target.options, stop, &mut idle, &|_| Ok(()))
                    .ok_or_else(|| Failure::Retry("stopped".into()))?
            }
        };
        Ok(Self {
            sender: Sender::new(connected).map_err(retry)?,
            mux: TsMuxer::default(),
            listener: matches!(target.mode, Mode::Listener { .. }),
            started: Instant::now(),
            audio_base: None,
            gate: Gate::default(),
            meter: Meter::default(),
        })
    }

    fn send_ts(&mut self, ts: &[u8]) {
        for chunk in ts.chunks(MAX_PAYLOAD) {
            self.sender.send(chunk);
        }
    }

    fn send_video(&mut self, frame: &VideoFrame, at: Instant, shared: &Shared) {
        if at < self.started || !self.gate.video(frame, at, shared, &mut self.meter) {
            return;
        }
        let t = (at.duration_since(self.started).as_micros() * 9 / 100) as u64;
        let ts = self.mux.video(&frame.data, frame.keyframe, t);
        self.send_ts(&ts);
        self.meter.frame(ts.len());
    }

    fn send_audio(&mut self, frame: &AudioFrame, at: Instant) {
        if at < self.started || !self.gate.audio(at) {
            return;
        }
        let t = match self.audio_base {
            Some((rtp0, t0)) if frame.rtp_time >= rtp0 => t0 + (frame.rtp_time - rtp0) * 15 / 8,
            _ => {
                let t0 = (at.duration_since(self.started).as_micros() * 9 / 100) as u64;
                self.audio_base = Some((frame.rtp_time, t0));
                t0
            }
        };
        let ts = self.mux.audio(&frame.data, t);
        self.send_ts(&ts);
        self.meter.bytes(ts.len());
    }
}

impl Link for Session {
    fn run(&mut self, rx: &Receiver<Media>, stop: &AtomicBool, shared: &Shared) -> Option<String> {
        shared.sending();
        shared.want_keyframe();
        while !stop.load(Ordering::Relaxed) {
            if let Err(reason) = self.sender.pump() {
                return Some(reason);
            }
            if self.sender.queued() < BACKLOG {
                match next_media(rx, self.sender.queued() > 0) {
                    Ok(Media::Video(frame, at)) => self.send_video(&frame, at, shared),
                    Ok(Media::Audio(frame, at)) => self.send_audio(&frame, at),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return None,
                }
            } else {
                thread::sleep(Duration::from_millis(1));
            }
            self.meter.publish(shared);
        }
        None
    }

    fn close(&mut self) {
        self.sender.close();
    }

    fn sent_media(&self) -> bool {
        self.meter.sent_media
    }

    fn reopen_at_once(&self) -> bool {
        self.listener
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(url: &str, stream_id: &str, passphrase: &str) -> Result<Target> {
        Target::parse(&SrtConfig {
            url: url.into(),
            stream_id: Some(stream_id.into()),
            passphrase: Some(passphrase.into()),
        })
    }

    #[test]
    fn addresses_are_taken_apart_as_senders_write_them() {
        let t = target("srt://live.example.com:9000", "", "").unwrap();
        assert_eq!(
            t.mode,
            Mode::Caller {
                host: "live.example.com".into(),
                port: 9000
            }
        );
        assert_eq!(
            (
                t.options.latency_ms,
                t.options.passphrase.clone(),
                t.options.stream_id.clone()
            ),
            (120, None, None)
        );
        // MediaMTX's form, with ffmpeg's microseconds.
        let t = target(
            "srt://127.0.0.1:8890?streamid=publish:mystream&pkt_size=1316&latency=2000000&passphrase=0123456789",
            "",
            "",
        )
        .unwrap();
        assert_eq!(t.options.stream_id.as_deref(), Some("publish:mystream"));
        assert_eq!(t.options.passphrase.as_deref(), Some("0123456789"));
        assert_eq!(t.options.latency_ms, 2000);
        assert_eq!(t.display(), "127.0.0.1:8890");
        // The fields win; percent-encoding is undone.
        let t = target(
            "srt://host:1?streamid=%23!%3A%3Ar%3Dlive&latency=500",
            "#!::r=other",
            "a long passphrase",
        )
        .unwrap();
        assert_eq!(t.options.stream_id.as_deref(), Some("#!::r=other"));
        assert_eq!(t.options.latency_ms, 500);
        let t = target("srt://host:1?streamid=%23!%3A%3Ar%3Dlive", "", "").unwrap();
        assert_eq!(t.options.stream_id.as_deref(), Some("#!::r=live"));
        // Waiting for receivers.
        let t = target("srt://:9000", "", "").unwrap();
        assert_eq!(
            t.mode,
            Mode::Listener {
                ip: None,
                port: 9000
            }
        );
        let t = target("srt://127.0.0.1:9000?mode=listener", "", "").unwrap();
        assert_eq!(
            t.mode,
            Mode::Listener {
                ip: Some("127.0.0.1".parse().unwrap()),
                port: 9000
            }
        );
        assert!(target("srt://host", "", "").is_err(), "no port");
        assert!(target("rtmp://host:1", "", "").is_err());
        assert!(
            target("srt://host:1", "", "short").is_err(),
            "passphrase too short"
        );
        assert!(target("srt://host:1?pbkeylen=20", "", "").is_err());
    }
}
