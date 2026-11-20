//! A small RTMP server that takes published streams and counts what arrives, for tests
//! and for trying the RTMP output without a server: `cargo run -p aw-transport --example
//! rtmp-sink`. It speaks enough of RTMP for publishers: the handshake, `connect`,
//! `createStream`, `publish` (checking the stream key), a ping, and media.
//!
//! Only built with the `test-sinks` feature, which this crate's tests and examples turn
//! on: the app is built without it.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Result, bail};
use aw_turn::crypto::same;
use serde::Serialize;

use crate::amf::{self, Amf};
use crate::rtmp::{
    AUDIO, COMMAND, ChunkReader, DATA, Message, PING_REQUEST, PING_RESPONSE, SET_CHUNK_SIZE,
    SET_PEER_BANDWIDTH, STREAM_BEGIN, USER_CONTROL, VIDEO, WINDOW_ACK_SIZE, write_message,
};

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RtmpSinkStats {
    /// Connections that started publishing.
    pub sessions: u64,
    /// Publishers turned away for the wrong stream key.
    pub refused: u64,
    pub app: String,
    pub video_frames: u64,
    pub keyframes: u64,
    /// Video sequence headers (SPS and PPS).
    pub video_headers: u64,
    pub audio_frames: u64,
    pub audio_headers: u64,
    pub audio_bytes: u64,
    pub last_keyframe_bytes: usize,
    /// From `onMetaData`.
    pub width: u32,
    pub height: u32,
    /// Timestamps of each kind never went down.
    pub timestamps_in_order: bool,
    pub last_video_ms: u32,
    pub last_audio_ms: u32,
    pub pings_answered: u64,
    /// Publishers that unpublished (deleteStream) before going.
    pub ended_cleanly: u64,
}

/// What the last session sent, kept for checking it plays.
#[derive(Debug, Clone, Default)]
pub struct Recording {
    /// The AVCDecoderConfigurationRecord's SPS and PPS.
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
    /// (ms, keyframe, NAL units length-prefixed).
    pub video: Vec<(u32, bool, Vec<u8>)>,
    pub audio_config: Vec<u8>,
    /// (ms, a raw AAC frame).
    pub audio: Vec<(u32, Vec<u8>)>,
}

struct State {
    key: Option<String>,
    stats: Mutex<RtmpSinkStats>,
    recording: Mutex<Option<Recording>>,
    record: bool,
}

pub struct RtmpSink {
    address: SocketAddr,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl RtmpSink {
    /// Listens on `listen`; publishers must use stream key `key` if one is given.
    /// `record` keeps what the last session sent ([`RtmpSink::recording`]).
    pub fn start(listen: SocketAddr, key: Option<String>, record: bool) -> Result<Self> {
        let listener = TcpListener::bind(listen)?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let state = Arc::new(State {
            key,
            stats: Mutex::new(RtmpSinkStats {
                timestamps_in_order: true,
                ..Default::default()
            }),
            recording: Mutex::new(None),
            record,
        });
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (state, stop) = (state.clone(), stop.clone());
            thread::Builder::new()
                .name("rtmp sink".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((socket, _)) => {
                                let (state, stop) = (state.clone(), stop.clone());
                                thread::spawn(move || {
                                    if let Err(e) = serve(socket, &state, &stop) {
                                        eprintln!("rtmp sink: {e:#}");
                                    }
                                });
                            }
                            Err(_) => thread::sleep(Duration::from_millis(20)),
                        }
                    }
                })?
        };
        Ok(Self {
            address,
            state,
            stop,
            thread: Some(thread),
        })
    }

    /// The address to publish to, with the application `live`.
    pub fn url(&self) -> String {
        format!("rtmp://{}/live", self.address)
    }

    pub fn stats(&self) -> RtmpSinkStats {
        self.state.stats.lock().unwrap().clone()
    }

    pub fn recording(&self) -> Option<Recording> {
        self.state.recording.lock().unwrap().clone()
    }
}

impl Drop for RtmpSink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Server chunk size, unlike the client's, to check that clients follow it.
const CHUNK: usize = 1000;

fn send(
    socket: &mut TcpStream,
    csid: u8,
    type_id: u8,
    stream_id: u32,
    payload: Vec<u8>,
) -> Result<()> {
    let mut out = Vec::new();
    write_message(
        &mut out,
        CHUNK,
        csid,
        &Message {
            type_id,
            stream_id,
            timestamp: 0,
            payload,
        },
    );
    socket.write_all(&out)?;
    Ok(())
}

fn command(socket: &mut TcpStream, stream_id: u32, values: &[Amf]) -> Result<()> {
    send(socket, 3, COMMAND, stream_id, amf::encode(values))
}

fn status(code: &str, level: &str) -> Amf {
    Amf::Object(vec![
        ("level".into(), Amf::str(level)),
        ("code".into(), Amf::str(code)),
        ("description".into(), Amf::str(code)),
    ])
}

fn serve(mut socket: TcpStream, state: &State, stop: &AtomicBool) -> Result<()> {
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    // The handshake: C0 and C1 in, S0, S1 and S2 (C1 echoed) out, C2 in.
    let mut c0c1 = vec![0u8; 1537];
    read_all(&mut socket, &mut c0c1, stop)?;
    if c0c1[0] != 3 {
        bail!("not RTMP");
    }
    let mut s = vec![3u8];
    s.extend(vec![0u8; 1536]);
    s.extend(&c0c1[1..]);
    socket.write_all(&s)?;
    let mut c2 = vec![0u8; 1536];
    read_all(&mut socket, &mut c2, stop)?;

    let mut reader = ChunkReader::default();
    let mut publishing = false;
    let mut recording = Recording::default();
    let mut buf = vec![0u8; 64 * 1024];
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        let n = match socket.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(_) => break Ok(()),
        };
        reader.push(&buf[..n]);
        let mut end = false;
        while let Some(m) = reader.next()? {
            if handle(&mut socket, state, &m, &mut publishing, &mut recording)? {
                end = true;
            }
        }
        if end {
            break Ok(());
        }
    };
    if publishing && state.record {
        *state.recording.lock().unwrap() = Some(recording);
    }
    let _ = socket.shutdown(Shutdown::Both);
    result
}

fn read_all(socket: &mut TcpStream, buf: &mut [u8], stop: &AtomicBool) -> Result<()> {
    let mut have = 0;
    while have < buf.len() {
        if stop.load(Ordering::Relaxed) {
            bail!("stopped");
        }
        match socket.read(&mut buf[have..]) {
            Ok(0) => bail!("closed during the handshake"),
            Ok(n) => have += n,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Acts on one message; true when the connection should end.
fn handle(
    socket: &mut TcpStream,
    state: &State,
    m: &Message,
    publishing: &mut bool,
    recording: &mut Recording,
) -> Result<bool> {
    let mut stats = state.stats.lock().unwrap();
    match m.type_id {
        USER_CONTROL if m.payload.get(..2) == Some(&PING_RESPONSE.to_be_bytes()) => {
            stats.pings_answered += 1;
        }
        VIDEO if *publishing && m.payload.len() >= 5 => {
            let keyframe = m.payload[0] >> 4 == 1;
            if m.payload[1] == 0 {
                stats.video_headers += 1;
                if let Some((sps, pps)) = parse_avc_config(&m.payload[5..]) {
                    recording.sps = sps;
                    recording.pps = pps;
                }
            } else {
                stats.video_frames += 1;
                if keyframe {
                    stats.keyframes += 1;
                    stats.last_keyframe_bytes = m.payload.len();
                }
                if m.timestamp < stats.last_video_ms {
                    stats.timestamps_in_order = false;
                }
                stats.last_video_ms = m.timestamp;
                if state.record {
                    recording
                        .video
                        .push((m.timestamp, keyframe, m.payload[5..].to_vec()));
                }
            }
        }
        AUDIO if *publishing && m.payload.len() >= 2 => {
            if m.payload[1] == 0 {
                stats.audio_headers += 1;
                recording.audio_config = m.payload[2..].to_vec();
            } else {
                stats.audio_frames += 1;
                stats.audio_bytes += m.payload.len() as u64 - 2;
                if m.timestamp < stats.last_audio_ms {
                    stats.timestamps_in_order = false;
                }
                stats.last_audio_ms = m.timestamp;
                if state.record {
                    recording.audio.push((m.timestamp, m.payload[2..].to_vec()));
                }
            }
        }
        DATA => {
            let values = amf::decode(&m.payload).unwrap_or_default();
            if let Some(meta) = values
                .iter()
                .find(|v| matches!(v, Amf::EcmaArray(_) | Amf::Object(_)))
            {
                let number = |k: &str| meta.get(k).and_then(Amf::as_number).unwrap_or(0.0) as u32;
                stats.width = number("width");
                stats.height = number("height");
            }
        }
        _ => {}
    }
    let Some((name, txn, values)) = m.command() else {
        return Ok(false);
    };
    match name.as_str() {
        "connect" => {
            stats.app = values
                .first()
                .and_then(|o| o.get("app"))
                .and_then(Amf::as_str)
                .unwrap_or("")
                .to_string();
            drop(stats);
            send(
                socket,
                2,
                WINDOW_ACK_SIZE,
                0,
                2_500_000u32.to_be_bytes().to_vec(),
            )?;
            let mut bandwidth = 2_500_000u32.to_be_bytes().to_vec();
            bandwidth.push(2);
            send(socket, 2, SET_PEER_BANDWIDTH, 0, bandwidth)?;
            send(
                socket,
                2,
                SET_CHUNK_SIZE,
                0,
                (CHUNK as u32).to_be_bytes().to_vec(),
            )?;
            command(
                socket,
                0,
                &[
                    Amf::str("_result"),
                    Amf::Number(txn),
                    Amf::Object(vec![
                        ("fmsVer".into(), Amf::str("FMS/3,0,1,123")),
                        ("capabilities".into(), Amf::Number(31.0)),
                    ]),
                    status("NetConnection.Connect.Success", "status"),
                ],
            )?;
        }
        "releaseStream" | "FCPublish" => {
            drop(stats);
            command(
                socket,
                0,
                &[
                    Amf::str("_result"),
                    Amf::Number(txn),
                    Amf::Null,
                    Amf::Undefined,
                ],
            )?;
        }
        "createStream" => {
            drop(stats);
            command(
                socket,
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
            let key = values.get(1).and_then(Amf::as_str).unwrap_or("");
            // Compared without stopping at the first difference, as secrets are.
            if state
                .key
                .as_deref()
                .is_some_and(|k| !same(k.as_bytes(), key.as_bytes()))
            {
                stats.refused += 1;
                drop(stats);
                command(
                    socket,
                    1,
                    &[
                        Amf::str("onStatus"),
                        Amf::Number(0.0),
                        Amf::Null,
                        status("NetStream.Publish.BadName", "error"),
                    ],
                )?;
                return Ok(true);
            }
            stats.sessions += 1;
            *publishing = true;
            drop(stats);
            let mut begin = STREAM_BEGIN.to_be_bytes().to_vec();
            begin.extend(1u32.to_be_bytes());
            send(socket, 2, USER_CONTROL, 0, begin)?;
            command(
                socket,
                1,
                &[
                    Amf::str("onStatus"),
                    Amf::Number(0.0),
                    Amf::Null,
                    status("NetStream.Publish.Start", "status"),
                ],
            )?;
            let mut ping = PING_REQUEST.to_be_bytes().to_vec();
            ping.extend(1234u32.to_be_bytes());
            send(socket, 2, USER_CONTROL, 0, ping)?;
        }
        "deleteStream" => {
            stats.ended_cleanly += 1;
        }
        _ => {}
    }
    Ok(false)
}

/// SPS and PPS from an AVCDecoderConfigurationRecord.
fn parse_avc_config(b: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    if b.len() < 8 || b[5] & 0x1f != 1 {
        return None;
    }
    let sps_len = u16::from_be_bytes([b[6], b[7]]) as usize;
    let sps = b.get(8..8 + sps_len)?.to_vec();
    let rest = &b[8 + sps_len..];
    if rest.len() < 3 || rest[0] != 1 {
        return None;
    }
    let pps_len = u16::from_be_bytes([rest[1], rest[2]]) as usize;
    let pps = rest.get(3..3 + pps_len)?.to_vec();
    Some((sps, pps))
}
