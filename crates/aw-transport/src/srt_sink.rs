//! A small SRT listener that takes streams and counts what arrives, for tests and for
//! trying the SRT output without a server: `cargo run -p aw-transport --example
//! srt-sink`. It acknowledges and asks for lost packets as libsrt does, decrypts with a
//! passphrase, checks the stream ID, and reads the transport stream back.
//!
//! Only built with the `test-sinks` feature, which this crate's tests and examples turn
//! on: the app is built without it.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Result;
use aw_proto::h264;
use aw_turn::crypto::same;
use serde::Serialize;

use crate::srt::conn::{self, Options, REJX_FORBIDDEN, Receiver};
use crate::ts::{AUDIO_PID, Pes, TsReader, VIDEO_PID};

#[derive(Debug, Clone, Default)]
pub struct SrtSinkOptions {
    /// Only this stream ID may connect (others are refused).
    pub stream_id: Option<String>,
    pub passphrase: Option<String>,
    /// Tests: throw away one in this many packets, as if lost on the way.
    pub drop_every: Option<u64>,
    /// Keep the transport stream of the last session ([`SrtSink::recording`]).
    pub record: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SrtSinkStats {
    pub sessions: u64,
    /// Callers turned away for their stream ID.
    pub refused: u64,
    pub stream_id: String,
    pub encrypted: bool,
    pub latency_ms: u64,
    pub packets: u64,
    pub retransmits: u64,
    /// Packets given up on (too late).
    pub lost: u64,
    pub video_frames: u64,
    pub keyframes: u64,
    pub last_keyframe_bytes: usize,
    pub audio_frames: u64,
    pub audio_bytes: u64,
    pub tables: u64,
    pub bad_tables: u64,
    pub continuity_errors: u64,
    /// Senders that said they were done (SHUTDOWN).
    pub ended_cleanly: u64,
}

struct State {
    options: SrtSinkOptions,
    stats: Mutex<SrtSinkStats>,
    recording: Mutex<Vec<u8>>,
}

pub struct SrtSink {
    address: SocketAddr,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SrtSink {
    pub fn start(listen: SocketAddr, options: SrtSinkOptions) -> Result<Self> {
        let socket = UdpSocket::bind(listen)?;
        let address = socket.local_addr()?;
        let state = Arc::new(State {
            options,
            stats: Mutex::default(),
            recording: Mutex::default(),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (state, stop) = (state.clone(), stop.clone());
            thread::Builder::new()
                .name("srt sink".into())
                .spawn(move || serve(&socket, &state, &stop))?
        };
        Ok(Self {
            address,
            state,
            stop,
            thread: Some(thread),
        })
    }

    pub fn url(&self) -> String {
        format!("srt://{}", self.address)
    }

    pub fn stats(&self) -> SrtSinkStats {
        self.state.stats.lock().unwrap().clone()
    }

    /// The transport stream the last session sent, if kept.
    pub fn recording(&self) -> Vec<u8> {
        self.state.recording.lock().unwrap().clone()
    }
}

impl Drop for SrtSink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn serve(socket: &UdpSocket, state: &State, stop: &AtomicBool) {
    let options = Options {
        passphrase: state.options.passphrase.clone(),
        key_len: 16,
        latency_ms: 120,
        stream_id: None,
    };
    // The stream ID is compared without stopping at the first difference: servers carry
    // a key in it. (The passphrase is never compared: it unwraps the caller's key.)
    let allow = |id: &str| match &state.options.stream_id {
        Some(want) if !same(want.as_bytes(), id.as_bytes()) => {
            state.stats.lock().unwrap().refused += 1;
            Err(REJX_FORBIDDEN)
        }
        _ => Ok(()),
    };
    while !stop.load(Ordering::Relaxed) {
        let Ok(s) = socket.try_clone() else {
            return;
        };
        if s.set_nonblocking(false).is_err()
            || s.set_read_timeout(Some(Duration::from_millis(50))).is_err()
        {
            return;
        }
        let Some(connected) = conn::accept(s, &options, stop, &mut || {}, &allow) else {
            return;
        };
        {
            let mut stats = state.stats.lock().unwrap();
            stats.sessions += 1;
            stats.stream_id = connected.stream_id.clone();
            stats.encrypted = connected.key.is_some();
            stats.latency_ms = connected.latency.as_millis() as u64;
        }
        if state.options.record {
            state.recording.lock().unwrap().clear();
        }
        let Ok(mut receiver) = Receiver::new(connected) else {
            return;
        };
        receiver.drop_every = state.options.drop_every;
        let mut reader = TsReader::default();
        let mut deliver = |payload: &[u8]| {
            if state.options.record {
                state.recording.lock().unwrap().extend_from_slice(payload);
            }
            let pes = reader.push(payload);
            count(state, &reader, &pes);
        };
        loop {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let going = receiver.pump(&mut deliver);
            {
                let mut stats = state.stats.lock().unwrap();
                stats.packets = receiver.packets;
                stats.retransmits = receiver.retransmits;
                stats.lost = receiver.lost;
            }
            match going {
                Ok(true) => thread::sleep(Duration::from_millis(1)),
                Ok(false) => {
                    state.stats.lock().unwrap().ended_cleanly += 1;
                    break;
                }
                Err(_) => break,
            }
        }
        let last = reader.finish();
        count(state, &reader, &last);
    }
}

fn count(state: &State, reader: &TsReader, pes: &[Pes]) {
    let mut stats = state.stats.lock().unwrap();
    stats.tables = reader.tables;
    stats.bad_tables = reader.bad_tables;
    stats.continuity_errors = reader.continuity_errors;
    for p in pes {
        match p.pid {
            VIDEO_PID => {
                stats.video_frames += 1;
                let idr = h264::nal_units(&p.payload)
                    .iter()
                    .any(|u| h264::nal_type(u) == h264::NAL_IDR);
                if p.random_access || idr {
                    stats.keyframes += 1;
                    stats.last_keyframe_bytes = p.payload.len();
                }
            }
            AUDIO_PID => {
                // ADTS frames, each with its length in its header.
                let mut at = 0;
                while at + 7 <= p.payload.len() && p.payload[at] == 0xff {
                    let h = &p.payload[at..];
                    let len =
                        ((h[3] as usize & 3) << 11) | (h[4] as usize) << 3 | (h[5] as usize) >> 5;
                    if len < 7 {
                        break;
                    }
                    stats.audio_frames += 1;
                    stats.audio_bytes += len as u64 - 7;
                    at += len;
                }
            }
            _ => {}
        }
    }
}
