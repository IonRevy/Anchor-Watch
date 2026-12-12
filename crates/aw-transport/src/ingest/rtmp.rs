//! The RTMP server programs and devices publish to: `rtmp://<this PC>:1935/live` with the
//! source's stream key (a GoPro takes it as one address, `.../live/<key>`).
//!
//! It speaks what publishers need: the handshake (the simple one, which ffmpeg and
//! librtmp-based devices accept), `connect`, `createStream`, `publish` checked against
//! the keys, acknowledgements, pings, and media as FLV tags (also inside aggregate
//! messages). Players are turned away: this server only takes streams in.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

use super::flv::{FlvReader, Problem};
use super::{Feed, Keys, bind_tcp};
use crate::amf::{self, Amf};
use crate::rtmp::{
    ACKNOWLEDGEMENT, AUDIO, COMMAND, COMMAND_AMF3, ChunkReader, Message, PING_REQUEST,
    PING_RESPONSE, SET_CHUNK_SIZE, SET_PEER_BANDWIDTH, STREAM_BEGIN, USER_CONTROL, VIDEO,
    WINDOW_ACK_SIZE, write_message,
};

const AGGREGATE: u8 = 22;
const HANDSHAKE: usize = 1536;
/// The chunk size this server writes with, once it said so.
const CHUNK: usize = 4096;
const WINDOW: u32 = 2_500_000;
/// Connections at once; a LAN has a handful of senders.
const MAX_CONNECTIONS: usize = 32;
/// The handshake and getting to `publish` may take this long.
const SETUP_LIMIT: Duration = Duration::from_secs(15);
/// A publisher that sends nothing for this long is gone.
const SILENCE: Duration = Duration::from_secs(15);

pub struct RtmpServer {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl RtmpServer {
    /// Listens on `ip` at `port`, or a free port if another program has it. Publishers
    /// must use one of `keys`.
    pub fn start(ip: IpAddr, port: u16, keys: Keys) -> Result<Self> {
        let listener = bind_tcp(ip, port)?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let open = Arc::new(AtomicUsize::new(0));
        let thread = {
            let stop = stop.clone();
            thread::Builder::new()
                .name("rtmp ingest".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((socket, peer)) => {
                                if open.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                                    let _ = socket.shutdown(Shutdown::Both);
                                    continue;
                                }
                                open.fetch_add(1, Ordering::Relaxed);
                                let (keys, stop, done) = (keys.clone(), stop.clone(), open.clone());
                                let spawned = thread::Builder::new()
                                    .name("rtmp publisher".into())
                                    .spawn(move || {
                                        if let Err(e) = serve(socket, peer, &keys, &stop) {
                                            eprintln!("rtmp ingest: {peer}: {e:#}");
                                        }
                                        done.fetch_sub(1, Ordering::Relaxed);
                                    });
                                if spawned.is_err() {
                                    open.fetch_sub(1, Ordering::Relaxed);
                                }
                            }
                            Err(_) => thread::sleep(Duration::from_millis(25)),
                        }
                    }
                })?
        };
        Ok(Self {
            port,
            stop,
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for RtmpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Conn {
    socket: TcpStream,
    peer: SocketAddr,
    reader: ChunkReader,
    out_chunk: usize,
    bytes_in: u64,
    acked: u64,
    /// The publisher's window: it wants an acknowledgement every this many bytes.
    window: u64,
    app: String,
    publishing: Option<(Arc<Feed>, u64)>,
    flv: FlvReader,
    /// Told the feed already (once per session is enough).
    reported_fatal: bool,
    reported_note: bool,
    end: bool,
}

fn serve(socket: TcpStream, peer: SocketAddr, keys: &Keys, stop: &AtomicBool) -> Result<()> {
    socket.set_nonblocking(false)?;
    let _ = socket.set_nodelay(true);
    socket.set_read_timeout(Some(Duration::from_millis(500)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let connected = Instant::now();
    let mut conn = Conn {
        socket,
        peer,
        reader: ChunkReader::default(),
        out_chunk: 128,
        bytes_in: 0,
        acked: 0,
        window: WINDOW as u64,
        app: String::new(),
        publishing: None,
        flv: FlvReader::default(),
        reported_fatal: false,
        reported_note: false,
        end: false,
    };
    conn.handshake(stop, connected)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut last_data = Instant::now();
    let result = loop {
        if stop.load(Ordering::Relaxed) || conn.end {
            break Ok(());
        }
        if let Some((feed, session)) = &conn.publishing
            && !feed.is_current(*session)
        {
            // The same key published again from elsewhere: that one wins.
            conn.publishing = None;
            break Ok(());
        }
        if conn.publishing.is_none() && connected.elapsed() > SETUP_LIMIT {
            break Ok(());
        }
        if last_data.elapsed() > SILENCE {
            break Ok(());
        }
        let n = match conn.socket.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break Ok(()),
        };
        last_data = Instant::now();
        conn.reader.push(&buf[..n]);
        conn.bytes_in += n as u64;
        if conn.bytes_in - conn.acked >= conn.window {
            conn.acked = conn.bytes_in;
            let n = (conn.bytes_in as u32).to_be_bytes().to_vec();
            if let Err(e) = conn.send(2, ACKNOWLEDGEMENT, 0, n) {
                break Err(e);
            }
        }
        let step = (|| -> Result<()> {
            while let Some(m) = conn.reader.next()? {
                conn.handle(&m, keys)?;
                if conn.end {
                    break;
                }
            }
            Ok(())
        })();
        if let Err(e) = step {
            break Err(e);
        }
    };
    if let Some((feed, session)) = conn.publishing.take() {
        let why = result
            .as_ref()
            .err()
            .map(|e| format!("the sender's stream could not be read: {e:#}"));
        feed.end(session, why);
    }
    let _ = conn.socket.shutdown(Shutdown::Both);
    result
}

impl Conn {
    /// C0 and C1 in, S0, S1 and S2 (C1 echoed) out, C2 in.
    fn handshake(&mut self, stop: &AtomicBool, started: Instant) -> Result<()> {
        let mut c0c1 = vec![0u8; 1 + HANDSHAKE];
        self.read_exact(&mut c0c1, stop, started)?;
        match c0c1[0] {
            3 => {}
            6 | 8 => bail!("the sender wants encrypted RTMP (RTMPE), which this does not do"),
            v => bail!("not RTMP (version {v})"),
        }
        let mut s = Vec::with_capacity(1 + 2 * HANDSHAKE);
        s.push(3);
        // Time, then zero where a version would be: the simple handshake.
        s.extend([0u8; 8]);
        let mut random = vec![0u8; HANDSHAKE - 8];
        let _ = getrandom::fill(&mut random);
        s.extend(random);
        s.extend(&c0c1[1..]);
        self.socket.write_all(&s)?;
        let mut c2 = vec![0u8; HANDSHAKE];
        self.read_exact(&mut c2, stop, started)?;
        self.bytes_in = (1 + 2 * HANDSHAKE) as u64;
        Ok(())
    }

    fn read_exact(&mut self, buf: &mut [u8], stop: &AtomicBool, started: Instant) -> Result<()> {
        let mut have = 0;
        while have < buf.len() {
            if stop.load(Ordering::Relaxed) || started.elapsed() > SETUP_LIMIT {
                bail!("the handshake did not finish");
            }
            match self.socket.read(&mut buf[have..]) {
                Ok(0) => bail!("closed during the handshake"),
                Ok(n) => have += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn send(&mut self, csid: u8, type_id: u8, stream_id: u32, payload: Vec<u8>) -> Result<()> {
        let mut out = Vec::new();
        write_message(
            &mut out,
            self.out_chunk,
            csid,
            &Message {
                type_id,
                stream_id,
                timestamp: 0,
                payload,
            },
        );
        self.socket.write_all(&out)?;
        Ok(())
    }

    fn command(&mut self, stream_id: u32, values: &[Amf]) -> Result<()> {
        self.send(3, COMMAND, stream_id, amf::encode(values))
    }

    fn status(&mut self, stream_id: u32, code: &str, level: &str, description: &str) -> Result<()> {
        self.command(
            stream_id,
            &[
                Amf::str("onStatus"),
                Amf::Number(0.0),
                Amf::Null,
                Amf::Object(vec![
                    ("level".into(), Amf::str(level)),
                    ("code".into(), Amf::str(code)),
                    ("description".into(), Amf::str(description)),
                ]),
            ],
        )
    }

    fn handle(&mut self, m: &Message, keys: &Keys) -> Result<()> {
        match m.type_id {
            WINDOW_ACK_SIZE => {
                if let Some(b) = m.payload.get(..4) {
                    self.window = (u32::from_be_bytes(b.try_into().unwrap()) as u64).max(4096);
                }
                return Ok(());
            }
            USER_CONTROL => {
                if m.payload.len() >= 6 && m.payload[..2] == PING_REQUEST.to_be_bytes() {
                    let mut reply = PING_RESPONSE.to_be_bytes().to_vec();
                    reply.extend(&m.payload[2..6]);
                    self.send(2, USER_CONTROL, 0, reply)?;
                }
                return Ok(());
            }
            VIDEO | AUDIO => {
                self.media(m.type_id, m.timestamp, &m.payload);
                return Ok(());
            }
            AGGREGATE => {
                self.aggregate(m);
                return Ok(());
            }
            COMMAND | COMMAND_AMF3 => {}
            _ => return Ok(()),
        }
        let Some((name, txn, values)) = m.command() else {
            return Ok(());
        };
        match name.as_str() {
            "connect" => {
                let info = values.first();
                self.app = info
                    .and_then(|o| o.get("app"))
                    .and_then(Amf::as_str)
                    .unwrap_or("")
                    .to_string();
                let encoding = info
                    .and_then(|o| o.get("objectEncoding"))
                    .and_then(Amf::as_number)
                    .unwrap_or(0.0);
                self.send(2, WINDOW_ACK_SIZE, 0, WINDOW.to_be_bytes().to_vec())?;
                let mut bandwidth = WINDOW.to_be_bytes().to_vec();
                bandwidth.push(2);
                self.send(2, SET_PEER_BANDWIDTH, 0, bandwidth)?;
                self.send(2, SET_CHUNK_SIZE, 0, (CHUNK as u32).to_be_bytes().to_vec())?;
                self.out_chunk = CHUNK;
                self.command(
                    0,
                    &[
                        Amf::str("_result"),
                        Amf::Number(txn),
                        Amf::Object(vec![
                            ("fmsVer".into(), Amf::str("FMS/3,0,1,123")),
                            ("capabilities".into(), Amf::Number(31.0)),
                        ]),
                        Amf::Object(vec![
                            ("level".into(), Amf::str("status")),
                            ("code".into(), Amf::str("NetConnection.Connect.Success")),
                            ("description".into(), Amf::str("Connection succeeded.")),
                            ("objectEncoding".into(), Amf::Number(encoding)),
                        ]),
                    ],
                )?;
            }
            "createStream" => {
                self.command(
                    0,
                    &[
                        Amf::str("_result"),
                        Amf::Number(txn),
                        Amf::Null,
                        Amf::Number(1.0),
                    ],
                )?;
            }
            "publish" => {
                let presented = values.get(1).and_then(Amf::as_str).unwrap_or("");
                let name = presented.split('?').next().unwrap_or("");
                let stream = m.stream_id.max(1);
                let found = keys.keyed(name).or_else(|| keys.keyed(&self.app)).or_else(|| keys.open());
                let Some(entry) = found else {
                    self.status(
                        stream,
                        "NetStream.Publish.BadName",
                        "error",
                        "This stream key is not known here.",
                    )?;
                    self.end = true;
                    return Ok(());
                };
                if let Some((old, session)) = self.publishing.take() {
                    old.end(session, None);
                }
                let session = entry.feed.begin(&self.peer.to_string());
                self.publishing = Some((entry.feed, session));
                self.flv = FlvReader::default();
                self.reported_fatal = false;
                self.reported_note = false;
                let mut begin = STREAM_BEGIN.to_be_bytes().to_vec();
                begin.extend(stream.to_be_bytes());
                self.send(2, USER_CONTROL, 0, begin)?;
                self.status(stream, "NetStream.Publish.Start", "status", "Publishing.")?;
            }
            "play" | "play2" => {
                self.status(
                    m.stream_id.max(1),
                    "NetStream.Play.StreamNotFound",
                    "error",
                    "This server takes streams in; it does not play them.",
                )?;
                self.end = true;
            }
            "FCUnpublish" | "deleteStream" | "closeStream" => {
                if let Some((feed, session)) = self.publishing.take() {
                    feed.end(session, None);
                }
                if txn > 0.0 && name == "FCUnpublish" {
                    self.command(0, &[Amf::str("_result"), Amf::Number(txn), Amf::Null])?;
                }
            }
            // releaseStream, FCPublish, _checkbw and the like: say yes.
            _ if txn > 0.0 => {
                self.command(
                    0,
                    &[
                        Amf::str("_result"),
                        Amf::Number(txn),
                        Amf::Null,
                        Amf::Undefined,
                    ],
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    fn media(&mut self, type_id: u8, ms: u32, tag: &[u8]) {
        let Some((feed, _)) = &self.publishing else {
            return;
        };
        let result = if type_id == VIDEO {
            self.flv.video(ms, tag)
        } else {
            self.flv.audio(ms, tag)
        };
        match result {
            Ok(Some(media)) => feed.push(media),
            Ok(None) => {}
            Err(Problem::Fatal(why)) => {
                if !std::mem::replace(&mut self.reported_fatal, true) {
                    feed.fail(why);
                }
            }
            Err(Problem::Note(why)) => {
                if !std::mem::replace(&mut self.reported_note, true) {
                    feed.set_note(Some(why));
                }
            }
        }
    }

    /// FLV tags packed into one message; their times count from the message's.
    fn aggregate(&mut self, m: &Message) {
        let b = &m.payload;
        let mut at = 0;
        let mut first: Option<u32> = None;
        while at + 11 <= b.len() {
            let kind = b[at] & 0x1f;
            let size = u32::from_be_bytes([0, b[at + 1], b[at + 2], b[at + 3]]) as usize;
            let ts = u32::from_be_bytes([b[at + 7], b[at + 4], b[at + 5], b[at + 6]]);
            let Some(tag) = b.get(at + 11..at + 11 + size) else {
                return;
            };
            let base = *first.get_or_insert(ts);
            let ms = m.timestamp.wrapping_add(ts.wrapping_sub(base));
            if kind == VIDEO || kind == AUDIO {
                self.media(kind, ms, tag);
            }
            // The tag, then the previous tag size.
            at += 11 + size + 4;
        }
    }
}
