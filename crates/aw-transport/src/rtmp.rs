//! Sending the stream to an RTMP server: Twitch, YouTube, Kick and Facebook (the last two
//! over RTMPS), Restream, nginx-rtmp, MediaMTX, SRS.
//!
//! RTMP runs over one TCP connection (TLS for `rtmps://`): a handshake, then messages cut
//! into chunks. The client connects to an application (`connect`), makes a stream
//! (`createStream`) and publishes it under the stream key (`publish`). Media goes as FLV
//! tags: the H.264 sequence header (SPS and PPS), then each picture with its NAL units
//! length-prefixed; the AAC sequence header, then each AAC frame. Timestamps are
//! milliseconds from when publishing started.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use aw_proto::h264;

use crate::amf::{self, Amf};
use crate::host::{AudioFrame, VideoFrame};
use crate::output::{AAC_CONFIG, Failure, Gate, Link, Media, Meter, Shared};
use crate::tls::TlsStream;

pub(crate) const SET_CHUNK_SIZE: u8 = 1;
pub(crate) const ACKNOWLEDGEMENT: u8 = 3;
pub(crate) const USER_CONTROL: u8 = 4;
pub(crate) const WINDOW_ACK_SIZE: u8 = 5;
pub(crate) const SET_PEER_BANDWIDTH: u8 = 6;
pub(crate) const AUDIO: u8 = 8;
pub(crate) const VIDEO: u8 = 9;
pub(crate) const COMMAND_AMF3: u8 = 17;
pub(crate) const DATA: u8 = 18;
pub(crate) const COMMAND: u8 = 20;

/// User control events.
pub(crate) const STREAM_BEGIN: u16 = 0;
pub(crate) const PING_REQUEST: u16 = 6;
pub(crate) const PING_RESPONSE: u16 = 7;

/// Chunk streams this client writes on.
const CS_CONTROL: u8 = 2;
const CS_COMMAND: u8 = 3;
const CS_AUDIO: u8 = 4;
const CS_DATA: u8 = 5;
const CS_VIDEO: u8 = 6;

/// Every chunk stream starts at 128 bytes; this client switches to 4096 at once.
const DEFAULT_CHUNK: usize = 128;
/// The largest chunk size either side may set. Encoders and servers use 128 to 4096;
/// nothing real needs more, and a huge one would let the other side make this one hold
/// on to that much at a time.
const MAX_CHUNK: usize = 1 << 20;
/// The largest message there is any reason to carry (a keyframe is a few hundred KB).
const MAX_MESSAGE: usize = 16 << 20;
/// How many chunk streams one connection may use at once (a real publisher uses a
/// handful), and how many bytes of unfinished messages it may have waiting in all.
const MAX_CHUNK_STREAMS: usize = 64;
const MAX_UNFINISHED: usize = 32 << 20;
const CHUNK: usize = 4096;
const HANDSHAKE: usize = 1536;
/// How long each step of making the session may take.
const STEP_LIMIT: Duration = Duration::from_secs(10);
/// Media waits in the channel (where lateness is measured) while this much is unsent.
const BACKLOG: usize = 256 * 1024;
/// Nothing written for this long while something waits: the connection is stuck.
const STALL_LIMIT: Duration = Duration::from_secs(15);
/// A server that closes the connection this soon after the stream started most likely
/// refused the stream key (Twitch does this).
const EARLY_CLOSE: Duration = Duration::from_secs(5);

/// Where to send: the server's address (`rtmp://` or `rtmps://` with the application,
/// as services give it) and the stream key. With no key, the address's last part is the
/// key.
#[derive(Debug, Clone)]
pub struct RtmpConfig {
    pub url: String,
    pub key: String,
}

/// An address taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) tls: bool,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) app: String,
    pub(crate) tc_url: String,
    pub(crate) stream: String,
}

impl Target {
    pub(crate) fn parse(config: &RtmpConfig) -> Result<Self> {
        let url = config.url.trim();
        let lower = url.to_ascii_lowercase();
        let (tls, rest) = if lower.starts_with("rtmps://") {
            (true, &url[8..])
        } else if lower.starts_with("rtmp://") {
            (false, &url[7..])
        } else {
            bail!("an RTMP address starts with rtmp:// or rtmps://");
        };
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let default_port = if tls { 443 } else { 1935 };
        let port_number = |p: &str| {
            p.parse::<u16>()
                .map_err(|_| anyhow!("\"{p}\" is not a port number"))
        };
        let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
            let Some((host, after)) = rest.split_once(']') else {
                bail!("the address's IPv6 server has no closing bracket");
            };
            match after.strip_prefix(':') {
                Some(p) => (host, port_number(p)?),
                None => (host, default_port),
            }
        } else {
            match authority.split_once(':') {
                Some((host, p)) => (host, port_number(p)?),
                None => (authority, default_port),
            }
        };
        if host.is_empty() {
            bail!("the address has no server name");
        }
        let path = path.trim_matches('/');
        let key = config.key.trim();
        let (app, stream) = if !key.is_empty() {
            (path.to_string(), key.to_string())
        } else {
            match path.rsplit_once('/') {
                Some((app, stream)) if !stream.is_empty() => (app.to_string(), stream.to_string()),
                _ => bail!(
                    "the stream key is missing: paste it under Stream key, or at the end of the address"
                ),
            }
        };
        let scheme = if tls { "rtmps" } else { "rtmp" };
        let shown_host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        let port_part = if port == default_port {
            String::new()
        } else {
            format!(":{port}")
        };
        Ok(Self {
            tls,
            host: host.to_string(),
            port,
            tc_url: format!("{scheme}://{shown_host}{port_part}/{app}"),
            app,
            stream,
        })
    }

    /// The server's name, for people.
    pub(crate) fn display(&self) -> String {
        let default_port = if self.tls { 443 } else { 1935 };
        if self.port == default_port {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// A byte stream to the server: TCP, or TLS over it.
trait Wire: Read + Write + Send {}
impl<T: Read + Write + Send> Wire for T {}

/// One RTMP message.
#[derive(Debug, Clone)]
pub(crate) struct Message {
    pub(crate) type_id: u8,
    pub(crate) stream_id: u32,
    pub(crate) timestamp: u32,
    pub(crate) payload: Vec<u8>,
}

impl Message {
    /// A command's name, transaction number and the rest of its values.
    pub(crate) fn command(&self) -> Option<(String, f64, Vec<Amf>)> {
        let body = match self.type_id {
            COMMAND => &self.payload[..],
            COMMAND_AMF3 => self.payload.get(1..)?,
            _ => return None,
        };
        let mut values = amf::decode(body).ok()?.into_iter();
        let name = values.next()?.as_str()?.to_string();
        let txn = values.next().and_then(|v| v.as_number()).unwrap_or(0.0);
        Some((name, txn, values.collect()))
    }
}

/// Writes one message as chunks: a full header, then continuation chunks.
pub(crate) fn write_message(out: &mut Vec<u8>, chunk_size: usize, csid: u8, message: &Message) {
    let Message {
        type_id,
        stream_id,
        timestamp,
        payload,
    } = message;
    let extended = *timestamp >= 0xff_ffff;
    let field = if extended { 0xff_ffff } else { *timestamp };
    out.push(csid & 0x3f);
    out.extend(&field.to_be_bytes()[1..]);
    out.extend(&(payload.len() as u32).to_be_bytes()[1..]);
    out.push(*type_id);
    out.extend(stream_id.to_le_bytes());
    if extended {
        out.extend(timestamp.to_be_bytes());
    }
    for (i, chunk) in payload.chunks(chunk_size).enumerate() {
        if i > 0 {
            out.push(0xc0 | (csid & 0x3f));
            if extended {
                out.extend(timestamp.to_be_bytes());
            }
        }
        out.extend(chunk);
    }
}

#[derive(Default)]
struct ChunkStream {
    timestamp: u32,
    delta: u32,
    length: usize,
    type_id: u8,
    stream_id: u32,
    extended: bool,
    payload: Vec<u8>,
}

/// Puts messages back together from chunks, as bytes arrive.
pub(crate) struct ChunkReader {
    pub(crate) chunk_size: usize,
    buf: Vec<u8>,
    streams: HashMap<u32, ChunkStream>,
    /// Bytes of messages begun and not yet whole, over all chunk streams.
    unfinished: usize,
}

impl Default for ChunkReader {
    fn default() -> Self {
        Self {
            chunk_size: DEFAULT_CHUNK,
            buf: Vec::new(),
            streams: HashMap::new(),
            unfinished: 0,
        }
    }
}

impl ChunkReader {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next whole message, once its last chunk is in. Takes Set Chunk Size itself.
    pub(crate) fn next(&mut self) -> Result<Option<Message>> {
        loop {
            let Some((used, message)) = self.chunk()? else {
                return Ok(None);
            };
            self.buf.drain(..used);
            if let Some(m) = message {
                if m.type_id == SET_CHUNK_SIZE && m.payload.len() >= 4 {
                    let size = u32::from_be_bytes(m.payload[..4].try_into().unwrap()) & 0x7fff_ffff;
                    if !(1..=MAX_CHUNK).contains(&(size as usize)) {
                        bail!("the other side set a chunk size of {size}");
                    }
                    self.chunk_size = size as usize;
                }
                return Ok(Some(m));
            }
        }
    }

    /// One chunk: the bytes it took, and the message it completed. None while the
    /// chunk is not all here.
    fn chunk(&mut self) -> Result<Option<(usize, Option<Message>)>> {
        let b = &self.buf;
        let Some(&first) = b.first() else {
            return Ok(None);
        };
        let fmt = first >> 6;
        let (csid, mut at) = match first & 0x3f {
            0 if b.len() >= 2 => (64 + b[1] as u32, 2),
            1 if b.len() >= 3 => (64 + b[1] as u32 + b[2] as u32 * 256, 3),
            0 | 1 => return Ok(None),
            id => (id as u32, 1),
        };
        let header = [11, 7, 3, 0][fmt as usize];
        if b.len() < at + header {
            return Ok(None);
        }
        let u24 = |i: usize| u32::from_be_bytes([0, b[i], b[i + 1], b[i + 2]]);
        if !self.streams.contains_key(&csid) && self.streams.len() >= MAX_CHUNK_STREAMS {
            bail!("the connection uses too many chunk streams at once");
        }
        let st = self.streams.entry(csid).or_default();
        let (mut field, mut length, mut type_id, mut stream_id) =
            (None, st.length, st.type_id, st.stream_id);
        if fmt <= 2 {
            field = Some(u24(at));
        }
        if fmt <= 1 {
            length = u24(at + 3) as usize;
            type_id = b[at + 6];
        }
        if fmt == 0 {
            stream_id = u32::from_le_bytes(b[at + 7..at + 11].try_into().unwrap());
        }
        at += header;
        let extended = match field {
            Some(f) => f == 0xff_ffff,
            None => st.extended,
        };
        let mut value = field.unwrap_or(0);
        if extended {
            if b.len() < at + 4 {
                return Ok(None);
            }
            value = u32::from_be_bytes(b[at..at + 4].try_into().unwrap());
            at += 4;
        }
        let continuing = !st.payload.is_empty();
        if continuing && fmt != 3 {
            bail!("a chunk interrupted a message on chunk stream {csid}");
        }
        if length > MAX_MESSAGE {
            bail!("a message of {length} bytes is too big");
        }
        let have = st.payload.len();
        let take = length.saturating_sub(have).min(self.chunk_size);
        if b.len() < at + take {
            return Ok(None);
        }
        if !continuing {
            match fmt {
                0 => st.timestamp = value,
                1 | 2 => {
                    st.delta = value;
                    st.timestamp = st.timestamp.wrapping_add(value);
                }
                _ => st.timestamp = st.timestamp.wrapping_add(st.delta),
            }
            st.length = length;
            st.type_id = type_id;
            st.stream_id = stream_id;
            st.extended = extended;
        }
        st.payload.extend_from_slice(&b[at..at + take]);
        at += take;
        self.unfinished += take;
        if st.payload.len() < st.length {
            if self.unfinished > MAX_UNFINISHED {
                bail!("too many unfinished messages are waiting");
            }
            return Ok(Some((at, None)));
        }
        let message = Message {
            type_id: st.type_id,
            stream_id: st.stream_id,
            timestamp: st.timestamp,
            payload: std::mem::take(&mut st.payload),
        };
        self.unfinished = self.unfinished.saturating_sub(message.payload.len());
        Ok(Some((at, Some(message))))
    }
}

/// The FLV video tag for H.264's parameter sets.
pub(crate) fn avc_sequence_header(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut b = vec![0x17, 0, 0, 0, 0];
    // AVCDecoderConfigurationRecord: version, profile, compatibility, level, 4-byte
    // lengths, one SPS, one PPS.
    b.extend([1, sps[1], sps[2], sps[3], 0xff, 0xe1]);
    b.extend((sps.len() as u16).to_be_bytes());
    b.extend(sps);
    b.push(1);
    b.extend((pps.len() as u16).to_be_bytes());
    b.extend(pps);
    b
}

/// The FLV video tag for one picture.
pub(crate) fn avc_picture(keyframe: bool, annex_b: &[u8]) -> Vec<u8> {
    let mut b = vec![if keyframe { 0x17 } else { 0x27 }, 1, 0, 0, 0];
    b.extend(h264::to_sample(annex_b));
    b
}

/// FLV audio tags: AAC, "44 kHz" (as FLV says for any AAC), 16-bit, stereo.
pub(crate) fn aac_sequence_header() -> Vec<u8> {
    let mut b = vec![0xaf, 0];
    b.extend(AAC_CONFIG);
    b
}

pub(crate) fn aac_frame(raw: &[u8]) -> Vec<u8> {
    let mut b = vec![0xaf, 1];
    b.extend(raw);
    b
}

fn describe(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::ConnectionRefused => {
            "the connection was refused (check the address and port)".into()
        }
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
            "the server did not answer in time".into()
        }
        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => {
            "the server dropped the connection".into()
        }
        io::ErrorKind::UnexpectedEof => "the server closed the connection".into(),
        _ => e.to_string(),
    }
}

pub(crate) struct Session {
    wire: Box<dyn Wire>,
    /// The socket under `wire`, to switch it between blocking and not.
    tcp: TcpStream,
    reader: ChunkReader,
    out: Vec<u8>,
    /// Sent of `out` so far.
    out_sent: usize,
    last_progress: Instant,
    stream_id: u32,
    stream_name: String,
    /// Bytes from the server, and the window it wants acknowledged.
    bytes_in: u64,
    acked: u64,
    window: u64,
    /// When publishing started: timestamps count from here.
    started: Instant,
    params: Option<(Vec<u8>, Vec<u8>)>,
    metadata_sent: bool,
    aac_header_sent: bool,
    /// (first RTP time, its timestamp) of the sound.
    audio_base: Option<(u64, u32)>,
    last_video: u32,
    last_audio: u32,
    gate: Gate,
    meter: Meter,
}

impl Session {
    /// Connects, publishes, and is ready for media.
    pub(crate) fn open(target: &Target, stop: &AtomicBool) -> Result<Self, Failure> {
        let retry = |reason: String| Failure::Retry(reason);
        let addresses: Vec<_> = (target.host.as_str(), target.port)
            .to_socket_addrs()
            .map_err(|_| retry(format!("could not find {}", target.host)))?
            .collect();
        let mut last_error = None;
        let mut tcp = None;
        for address in &addresses {
            if stop.load(Ordering::Relaxed) {
                return Err(retry("stopped".into()));
            }
            match TcpStream::connect_timeout(address, Duration::from_secs(5)) {
                Ok(s) => {
                    tcp = Some(s);
                    break;
                }
                Err(e) => last_error = Some(e),
            }
        }
        let tcp = tcp.ok_or_else(|| {
            retry(last_error.map_or_else(
                || format!("could not find {}", target.host),
                |e| describe(&e),
            ))
        })?;
        let io = |e: io::Error| retry(describe(&e));
        let _ = tcp.set_nodelay(true);
        tcp.set_read_timeout(Some(STEP_LIMIT)).map_err(io)?;
        tcp.set_write_timeout(Some(STEP_LIMIT)).map_err(io)?;
        let raw = tcp.try_clone().map_err(io)?;
        let wire: Box<dyn Wire> = if target.tls {
            Box::new(
                TlsStream::connect(tcp, &target.host)
                    .map_err(|e| retry(format!("could not make a secure connection: {e:#}")))?,
            )
        } else {
            Box::new(tcp)
        };
        let mut session = Self {
            wire,
            tcp: raw,
            reader: ChunkReader::default(),
            out: Vec::new(),
            out_sent: 0,
            last_progress: Instant::now(),
            stream_id: 0,
            stream_name: target.stream.clone(),
            bytes_in: 0,
            acked: 0,
            window: 2_500_000,
            started: Instant::now(),
            params: None,
            metadata_sent: false,
            aac_header_sent: false,
            audio_base: None,
            last_video: 0,
            last_audio: 0,
            gate: Gate::default(),
            meter: Meter::default(),
        };
        session.handshake().map_err(io)?;
        session.publish(target)?;
        session.started = Instant::now();
        session.tcp.set_nonblocking(true).map_err(io)?;
        Ok(session)
    }

    /// C0 and C1 out, S0, S1 and S2 in, C2 (S1 echoed) out.
    fn handshake(&mut self) -> io::Result<()> {
        let mut c0c1 = vec![0u8; 1 + HANDSHAKE];
        c0c1[0] = 3;
        let _ = getrandom::fill(&mut c0c1[9..]);
        self.wire.write_all(&c0c1)?;
        self.wire.flush()?;
        let mut s0 = [0u8; 1];
        self.wire.read_exact(&mut s0)?;
        if s0[0] != 3 {
            return Err(io::Error::other(format!(
                "the server does not speak RTMP (it answered {:#04x})",
                s0[0]
            )));
        }
        let mut s1 = vec![0u8; HANDSHAKE];
        self.wire.read_exact(&mut s1)?;
        self.wire.write_all(&s1)?;
        self.wire.flush()?;
        let mut s2 = vec![0u8; HANDSHAKE];
        self.wire.read_exact(&mut s2)?;
        self.bytes_in = (1 + 2 * HANDSHAKE) as u64;
        Ok(())
    }

    /// connect, createStream and publish, each waiting for the server's answer.
    fn publish(&mut self, target: &Target) -> Result<(), Failure> {
        let io = |e: anyhow::Error| Failure::Retry(format!("{e:#}"));
        self.queue(
            CS_CONTROL,
            SET_CHUNK_SIZE,
            0,
            0,
            (CHUNK as u32).to_be_bytes().to_vec(),
        );
        self.command(
            0,
            &[
                Amf::str("connect"),
                Amf::Number(1.0),
                Amf::Object(vec![
                    ("app".into(), Amf::str(&target.app)),
                    ("type".into(), Amf::str("nonprivate")),
                    (
                        "flashVer".into(),
                        Amf::str("FMLE/3.0 (compatible; Anchor Watch)"),
                    ),
                    ("swfUrl".into(), Amf::str(&target.tc_url)),
                    ("tcUrl".into(), Amf::str(&target.tc_url)),
                ]),
            ],
        );
        self.flush_blocking().map_err(io)?;
        let (name, _, values) = self.answer(1.0).map_err(io)?;
        if name == "_error" {
            let why = info_text(&values).unwrap_or_else(|| "no reason given".into());
            return Err(Failure::Refused(format!(
                "the server refused the application \"{}\": {why}",
                target.app
            )));
        }

        let stream = Amf::str(&target.stream);
        self.command(
            0,
            &[
                Amf::str("releaseStream"),
                Amf::Number(2.0),
                Amf::Null,
                stream.clone(),
            ],
        );
        self.command(
            0,
            &[
                Amf::str("FCPublish"),
                Amf::Number(3.0),
                Amf::Null,
                stream.clone(),
            ],
        );
        self.command(0, &[Amf::str("createStream"), Amf::Number(4.0), Amf::Null]);
        self.flush_blocking().map_err(io)?;
        let (name, _, values) = self.answer(4.0).map_err(io)?;
        let id = values.get(1).and_then(Amf::as_number);
        let Some(id) = id.filter(|_| name == "_result") else {
            return Err(Failure::Retry("the server could not make a stream".into()));
        };
        self.stream_id = id as u32;

        self.command(
            self.stream_id,
            &[
                Amf::str("publish"),
                Amf::Number(5.0),
                Amf::Null,
                stream,
                Amf::str("live"),
            ],
        );
        self.flush_blocking().map_err(io)?;
        let deadline = Instant::now() + STEP_LIMIT;
        loop {
            let message = match self.read_blocking(deadline) {
                Ok(m) => m,
                Err(e) if is_closed(&e) => {
                    return Err(Failure::Refused(
                        "the server closed the connection when the stream was published: it most likely does not accept the stream key".into(),
                    ));
                }
                Err(e) => return Err(io(e)),
            };
            let Some((name, _, values)) = message.command() else {
                continue;
            };
            if name != "onStatus" {
                continue;
            }
            let info = values.get(1);
            let code = info
                .and_then(|i| i.get("code"))
                .and_then(Amf::as_str)
                .unwrap_or("");
            match code {
                "NetStream.Publish.Start" => return Ok(()),
                "NetStream.Publish.BadName" => {
                    return Err(Failure::Refused(
                        "the server refused the stream key (not known, or already in use)".into(),
                    ));
                }
                _ if info.and_then(|i| i.get("level")).and_then(Amf::as_str) == Some("error") => {
                    let why = info_text(&values).unwrap_or_else(|| code.to_string());
                    return Err(Failure::Refused(format!(
                        "the server refused the stream: {why}"
                    )));
                }
                _ => {}
            }
        }
    }

    fn queue(&mut self, csid: u8, type_id: u8, stream_id: u32, timestamp: u32, payload: Vec<u8>) {
        write_message(
            &mut self.out,
            CHUNK,
            csid,
            &Message {
                type_id,
                stream_id,
                timestamp,
                payload,
            },
        );
    }

    fn command(&mut self, stream_id: u32, values: &[Amf]) {
        self.queue(CS_COMMAND, COMMAND, stream_id, 0, amf::encode(values));
    }

    /// The server's `_result` or `_error` for transaction `txn`.
    fn answer(&mut self, txn: f64) -> Result<(String, f64, Vec<Amf>)> {
        let deadline = Instant::now() + STEP_LIMIT;
        loop {
            let message = self.read_blocking(deadline)?;
            if let Some((name, t, values)) = message.command()
                && t == txn
                && (name == "_result" || name == "_error")
            {
                return Ok((name, t, values));
            }
        }
    }

    /// The next message other than protocol control (which is taken care of).
    fn read_blocking(&mut self, deadline: Instant) -> Result<Message> {
        loop {
            if let Some(m) = self.reader.next()? {
                if !self.control(&m) {
                    return Ok(m);
                }
                self.flush_blocking()?;
                continue;
            }
            if Instant::now() > deadline {
                bail!("the server did not answer in time");
            }
            let mut buf = [0u8; 16 * 1024];
            match self.wire.read(&mut buf) {
                Ok(0) => bail!("the server closed the connection"),
                Ok(n) => self.received(&buf[..n]),
                Err(e) => bail!(describe(&e)),
            }
        }
    }

    fn received(&mut self, bytes: &[u8]) {
        self.reader.push(bytes);
        self.bytes_in += bytes.len() as u64;
        if self.bytes_in - self.acked >= self.window {
            self.acked = self.bytes_in;
            let n = (self.bytes_in as u32).to_be_bytes().to_vec();
            self.queue(CS_CONTROL, ACKNOWLEDGEMENT, 0, 0, n);
        }
    }

    /// Takes care of protocol control messages; true if it was one.
    fn control(&mut self, m: &Message) -> bool {
        match m.type_id {
            SET_CHUNK_SIZE | ACKNOWLEDGEMENT | SET_PEER_BANDWIDTH => true,
            WINDOW_ACK_SIZE => {
                if let Some(b) = m.payload.get(..4) {
                    self.window = u32::from_be_bytes(b.try_into().unwrap()).max(1) as u64;
                }
                true
            }
            USER_CONTROL => {
                if m.payload.len() >= 6 && m.payload[..2] == PING_REQUEST.to_be_bytes() {
                    let mut reply = PING_RESPONSE.to_be_bytes().to_vec();
                    reply.extend(&m.payload[2..6]);
                    self.queue(CS_CONTROL, USER_CONTROL, 0, 0, reply);
                }
                true
            }
            _ => false,
        }
    }

    fn flush_blocking(&mut self) -> Result<()> {
        self.wire
            .write_all(&self.out[self.out_sent..])
            .map_err(|e| anyhow!(describe(&e)))?;
        self.wire.flush().map_err(|e| anyhow!(describe(&e)))?;
        self.out.clear();
        self.out_sent = 0;
        Ok(())
    }

    fn pending(&self) -> usize {
        self.out.len() - self.out_sent
    }

    /// Writes what the socket takes now.
    fn flush_some(&mut self) -> Result<(), String> {
        while self.pending() > 0 {
            match self.wire.write(&self.out[self.out_sent..]) {
                Ok(0) => return Err("the server closed the connection".into()),
                Ok(n) => {
                    self.out_sent += n;
                    self.last_progress = Instant::now();
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(describe(&e)),
            }
        }
        match self.wire.flush() {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(describe(&e)),
        }
        if self.pending() == 0 {
            self.out.clear();
            self.out_sent = 0;
            self.last_progress = Instant::now();
        } else if self.out_sent > 1 << 20 {
            self.out.drain(..self.out_sent);
            self.out_sent = 0;
        }
        Ok(())
    }

    /// Reads what the server sent, if anything, and acts on it.
    fn pump_in(&mut self) -> Result<(), String> {
        let mut buf = [0u8; 16 * 1024];
        loop {
            match self.wire.read(&mut buf) {
                Ok(0) => return Err(self.closed()),
                Ok(n) => self.received(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(describe(&e)),
            }
        }
        while let Some(m) = self.reader.next().map_err(|e| format!("{e:#}"))? {
            if self.control(&m) {
                continue;
            }
            if let Some((name, _, values)) = m.command() {
                let info = values.get(1);
                let level = info.and_then(|i| i.get("level")).and_then(Amf::as_str);
                if name == "onStatus" && level == Some("error") {
                    let why = info_text(&values).unwrap_or_else(|| "no reason given".into());
                    return Err(format!("the server stopped the stream: {why}"));
                }
            }
        }
        Ok(())
    }

    fn closed(&self) -> String {
        if self.started.elapsed() < EARLY_CLOSE {
            "the server closed the connection right after the stream started (is the stream key right?)".into()
        } else {
            "the server closed the connection".into()
        }
    }

    fn since_start(&self, at: Instant) -> u32 {
        at.saturating_duration_since(self.started).as_millis() as u32
    }

    fn send_video(&mut self, frame: &VideoFrame, at: Instant, shared: &Shared) {
        // What waited while the session was being made is old.
        if at < self.started || !self.gate.video(frame, at, shared, &mut self.meter) {
            return;
        }
        let ts = self.since_start(at).max(self.last_video);
        self.last_video = ts;
        if frame.keyframe
            && let Some(params) = h264::parameter_sets(&frame.data)
            && params.0.len() >= 4
            && self.params.as_ref() != Some(&params)
        {
            if !self.metadata_sent {
                self.metadata(&params.0);
            }
            let header = avc_sequence_header(&params.0, &params.1);
            self.queue(CS_VIDEO, VIDEO, self.stream_id, ts, header);
            self.params = Some(params);
        }
        if self.params.is_none() {
            // Pictures mean nothing before their parameter sets.
            shared.want_keyframe();
            return;
        }
        let body = avc_picture(frame.keyframe, &frame.data);
        let len = body.len();
        self.queue(CS_VIDEO, VIDEO, self.stream_id, ts, body);
        self.meter.frame(len);
    }

    fn metadata(&mut self, sps: &[u8]) {
        let mut props = Vec::new();
        if let Ok((width, height)) = h264::picture_size(sps) {
            props.push(("width".into(), Amf::Number(width as f64)));
            props.push(("height".into(), Amf::Number(height as f64)));
        }
        props.extend([
            ("videocodecid".into(), Amf::Number(7.0)),
            ("audiocodecid".into(), Amf::Number(10.0)),
            ("audiosamplerate".into(), Amf::Number(48_000.0)),
            ("audiosamplesize".into(), Amf::Number(16.0)),
            ("stereo".into(), Amf::Bool(true)),
            ("encoder".into(), Amf::str("Anchor Watch")),
        ]);
        let body = amf::encode(&[
            Amf::str("@setDataFrame"),
            Amf::str("onMetaData"),
            Amf::EcmaArray(props),
        ]);
        self.queue(CS_DATA, DATA, self.stream_id, 0, body);
        self.metadata_sent = true;
    }

    fn send_audio(&mut self, frame: &AudioFrame, at: Instant) {
        if at < self.started || !self.gate.audio(at) {
            return;
        }
        let ts = match self.audio_base {
            Some((rtp0, ts0)) if frame.rtp_time >= rtp0 => {
                ts0 + ((frame.rtp_time - rtp0) * 1000 / 48_000) as u32
            }
            _ => {
                let ts0 = self.since_start(at);
                self.audio_base = Some((frame.rtp_time, ts0));
                ts0
            }
        }
        .max(self.last_audio);
        self.last_audio = ts;
        if !self.aac_header_sent {
            self.queue(CS_AUDIO, AUDIO, self.stream_id, ts, aac_sequence_header());
            self.aac_header_sent = true;
        }
        let body = aac_frame(&frame.data);
        let len = body.len();
        self.queue(CS_AUDIO, AUDIO, self.stream_id, ts, body);
        self.meter.bytes(len);
    }
}

impl Link for Session {
    fn run(&mut self, rx: &Receiver<Media>, stop: &AtomicBool, shared: &Shared) -> Option<String> {
        shared.sending();
        shared.want_keyframe();
        while !stop.load(Ordering::Relaxed) {
            if let Err(reason) = self.pump_in().and_then(|()| self.flush_some()) {
                return Some(reason);
            }
            if self.pending() < BACKLOG {
                match rx.recv_timeout(Duration::from_millis(5)) {
                    Ok(Media::Video(frame, at)) => self.send_video(&frame, at, shared),
                    Ok(Media::Audio(frame, at)) => self.send_audio(&frame, at),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return None,
                }
            } else if self.last_progress.elapsed() > STALL_LIMIT {
                return Some("the server stopped taking the stream".into());
            } else {
                thread::sleep(Duration::from_millis(2));
            }
            self.meter.publish(shared);
        }
        None
    }

    /// Unpublishes and deletes the stream, as far as the server takes it in a second.
    fn close(&mut self) {
        let stream = Amf::str(&self.stream_name.clone());
        self.command(
            0,
            &[Amf::str("FCUnpublish"), Amf::Number(6.0), Amf::Null, stream],
        );
        self.command(
            0,
            &[
                Amf::str("deleteStream"),
                Amf::Number(7.0),
                Amf::Null,
                Amf::Number(self.stream_id as f64),
            ],
        );
        let _ = self.tcp.set_nonblocking(false);
        let _ = self.tcp.set_write_timeout(Some(Duration::from_secs(1)));
        let _ = self.flush_blocking();
        let _ = self.tcp.shutdown(Shutdown::Both);
    }

    fn sent_media(&self) -> bool {
        self.meter.sent_media
    }
}

/// The description (or code) in a status or error's info object.
fn info_text(values: &[Amf]) -> Option<String> {
    let info = values.get(1)?;
    info.get("description")
        .or_else(|| info.get("code"))
        .and_then(Amf::as_str)
        .map(str::to_string)
}

fn is_closed(e: &anyhow::Error) -> bool {
    let text = format!("{e:#}");
    text.contains("closed the connection") || text.contains("dropped the connection")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(url: &str, key: &str) -> Result<Target> {
        Target::parse(&RtmpConfig {
            url: url.into(),
            key: key.into(),
        })
    }

    #[test]
    fn addresses_are_taken_apart_as_services_give_them() {
        let t = target("rtmp://live.twitch.tv/app", "live_123").unwrap();
        assert_eq!(
            (
                t.tls,
                t.host.as_str(),
                t.port,
                t.app.as_str(),
                t.stream.as_str()
            ),
            (false, "live.twitch.tv", 1935, "app", "live_123")
        );
        assert_eq!(t.tc_url, "rtmp://live.twitch.tv/app");
        let t = target("rtmps://live-api-s.facebook.com:443/rtmp/", "FB-1?s_bl=1").unwrap();
        assert_eq!((t.tls, t.port, t.app.as_str()), (true, 443, "rtmp"));
        assert_eq!(t.stream, "FB-1?s_bl=1");
        assert_eq!(t.display(), "live-api-s.facebook.com");
        // The key at the end of the address.
        let t = target("rtmp://127.0.0.1:1936/live/stream1", "").unwrap();
        assert_eq!(
            (t.port, t.app.as_str(), t.stream.as_str(), t.tc_url.as_str()),
            (1936, "live", "stream1", "rtmp://127.0.0.1:1936/live")
        );
        assert_eq!(t.display(), "127.0.0.1:1936");
        // MediaMTX as OBS is told to use it: no application, the path as the key.
        let t = target("rtmp://localhost", "mystream").unwrap();
        assert_eq!((t.app.as_str(), t.stream.as_str()), ("", "mystream"));
        let t = target("rtmp://[::1]:1935/live", "k").unwrap();
        assert_eq!(t.host, "::1");
        assert!(target("rtmp://live.twitch.tv/app", "").is_err(), "no key");
        assert!(target("https://example.com/app", "k").is_err());
        assert!(target("rtmp:///app", "k").is_err());
        assert!(target("rtmp://host:port/app", "k").is_err());
    }

    #[test]
    fn messages_survive_chunking_with_any_chunk_size() {
        let big = Message {
            type_id: VIDEO,
            stream_id: 1,
            timestamp: 1234,
            payload: (0..10_000).map(|i| i as u8).collect(),
        };
        let late = Message {
            type_id: AUDIO,
            stream_id: 1,
            // Past 0xffffff ms (4.6 hours): the extended timestamp.
            timestamp: 0x0123_4567,
            payload: vec![7; 300],
        };
        let empty = Message {
            type_id: COMMAND,
            stream_id: 0,
            timestamp: 0,
            payload: Vec::new(),
        };
        for size in [128, 4096] {
            let mut bytes = Vec::new();
            let set = Message {
                type_id: SET_CHUNK_SIZE,
                stream_id: 0,
                timestamp: 0,
                payload: (size as u32).to_be_bytes().to_vec(),
            };
            write_message(&mut bytes, DEFAULT_CHUNK, CS_CONTROL, &set);
            for m in [&big, &late, &empty, &big] {
                write_message(&mut bytes, size, if m.type_id == AUDIO { 4 } else { 6 }, m);
            }
            // Fed a few bytes at a time, as a network would.
            let mut reader = ChunkReader::default();
            let mut got = Vec::new();
            for piece in bytes.chunks(333) {
                reader.push(piece);
                while let Some(m) = reader.next().unwrap() {
                    got.push(m);
                }
            }
            assert_eq!((got[0].type_id, reader.chunk_size), (SET_CHUNK_SIZE, size));
            let got: Vec<_> = got[1..]
                .iter()
                .map(|m| (m.type_id, m.stream_id, m.timestamp, m.payload.clone()))
                .collect();
            let want: Vec<_> = [&big, &late, &empty, &big]
                .iter()
                .map(|m| (m.type_id, m.stream_id, m.timestamp, m.payload.clone()))
                .collect();
            assert_eq!(got, want, "chunk size {size}");
        }
    }

    /// A full (type 0) header on chunk stream `csid` for a message of `length` bytes,
    /// followed by the first `chunk` bytes of it.
    fn begun_message(csid: u32, length: usize, chunk: usize) -> Vec<u8> {
        let mut b = if csid < 64 {
            vec![csid as u8]
        } else {
            vec![0, (csid - 64) as u8]
        };
        b.extend([0, 0, 0]);
        b.extend(&(length as u32).to_be_bytes()[1..]);
        b.push(VIDEO);
        b.extend(1u32.to_le_bytes());
        b.extend(std::iter::repeat_n(0xabu8, chunk));
        b
    }

    #[test]
    fn a_connection_cannot_make_the_reader_hold_on_to_too_much() {
        // The largest message a header can name (24 bits) is waited for, not refused.
        let mut reader = ChunkReader::default();
        reader.push(&begun_message(3, 0xff_ffff, 10));
        assert!(reader.next().unwrap().is_none());

        // Chunk streams beyond a sensible number are refused.
        let mut reader = ChunkReader::default();
        for csid in 0..MAX_CHUNK_STREAMS as u32 {
            reader.push(&begun_message(64 + csid, 4096, DEFAULT_CHUNK));
            assert!(reader.next().unwrap().is_none());
        }
        reader.push(&begun_message(
            64 + MAX_CHUNK_STREAMS as u32,
            4096,
            DEFAULT_CHUNK,
        ));
        assert!(reader.next().is_err());

        // A chunk size past the limit is refused; the limit itself is taken.
        for (size, ok) in [(MAX_CHUNK, true), (MAX_CHUNK + 1, false)] {
            let mut reader = ChunkReader::default();
            let set = Message {
                type_id: SET_CHUNK_SIZE,
                stream_id: 0,
                timestamp: 0,
                payload: (size as u32).to_be_bytes().to_vec(),
            };
            let mut bytes = Vec::new();
            write_message(&mut bytes, DEFAULT_CHUNK, CS_CONTROL, &set);
            reader.push(&bytes);
            assert_eq!(reader.next().is_ok(), ok, "chunk size {size}");
        }

        // Unfinished messages may not add up to more than the limit, however many chunk
        // streams they are spread over.
        let mut reader = ChunkReader {
            chunk_size: MAX_CHUNK,
            ..Default::default()
        };
        let mut csid = 3;
        let mut pushed = 0;
        let result = loop {
            reader.push(&begun_message(csid, 2 * MAX_CHUNK, MAX_CHUNK));
            pushed += MAX_CHUNK;
            match reader.next() {
                Ok(None) => csid += 1,
                other => break other,
            }
        };
        assert!(result.is_err(), "{result:?}");
        assert!(pushed > MAX_UNFINISHED && pushed <= MAX_UNFINISHED + MAX_CHUNK);
        // Finishing a message gives its bytes back.
        let mut reader = ChunkReader::default();
        reader.push(&begun_message(3, 100, 100));
        assert_eq!(reader.next().unwrap().unwrap().payload.len(), 100);
        assert_eq!(reader.unfinished, 0);
    }

    /// Header compression as servers use it: a full header, then a delta-only header,
    /// then a header-less chunk that repeats the delta.
    #[test]
    fn compressed_headers_carry_timestamps_forward() {
        let mut bytes = vec![0x04, 0, 0, 10, 0, 0, 2, AUDIO, 1, 0, 0, 0, 0xaa, 0xbb];
        bytes.extend([0x84, 0, 0, 20, 0xcc, 0xdd]); // fmt 2: +20 ms
        bytes.extend([0xc4, 0xee, 0xff]); // fmt 3: +20 ms again
        let mut reader = ChunkReader::default();
        reader.push(&bytes);
        let mut times = Vec::new();
        while let Some(m) = reader.next().unwrap() {
            assert_eq!((m.type_id, m.stream_id, m.payload.len()), (AUDIO, 1, 2));
            times.push(m.timestamp);
        }
        assert_eq!(times, [10, 30, 50]);
    }

    #[test]
    fn flv_tags_are_as_players_expect() {
        let sps = aw_proto::h264::testing::sps(100, 1280, 720);
        let pps = vec![0x68, 0xce, 0x3c, 0x80];
        let header = avc_sequence_header(&sps, &pps);
        assert_eq!(&header[..5], &[0x17, 0, 0, 0, 0]);
        assert_eq!(&header[5..11], &[1, 100, 0, 42, 0xff, 0xe1]);
        assert_eq!(&header[11..13], &(sps.len() as u16).to_be_bytes());
        let mut au = vec![0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1];
        au.extend(&sps);
        au.extend([0, 0, 1, 0x65, 1, 2, 3]);
        let picture = avc_picture(true, &au);
        assert_eq!(picture, [0x17, 1, 0, 0, 0, 0, 0, 0, 4, 0x65, 1, 2, 3]);
        assert_eq!(aac_sequence_header(), [0xaf, 0, 0x11, 0x90]);
        assert_eq!(aac_frame(&[9, 9]), [0xaf, 1, 9, 9]);
    }
}
