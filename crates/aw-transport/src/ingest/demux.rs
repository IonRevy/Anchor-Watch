//! MPEG transport streams from any sender (SRT callers, IP cameras over HTTP, a GoPro over
//! UDP). Unlike the SRT test server's reader, nothing is assumed about the packet IDs: the
//! program table (PAT) says where the stream table (PMT) is, and that says which streams
//! carry H.264 and AAC. PES packets become media with their presentation times, the
//! 33-bit 90 kHz clock followed across its wrap.

use std::collections::HashMap;
use std::sync::Arc;

use aw_proto::h264::{self, NAL_IDR, NAL_PPS, NAL_SPS};

use super::{AacConfig, Media};
use crate::ts::{PACKET, crc32};

const PAT_PID: u16 = 0;
const NULL_PID: u16 = 0x1fff;
const H264: u8 = 0x1b;
const AAC_ADTS: u8 = 0x0f;
/// A PES packet larger than this is not a picture anyone sends.
const MAX_PES: usize = 16 << 20;
const MASK_33: u64 = (1 << 33) - 1;

#[derive(Default)]
struct Pes {
    pts: Option<u64>,
    dts: Option<u64>,
    random_access: bool,
    data: Vec<u8>,
    /// Payload bytes the header says follow (none for video, usually).
    expected: Option<usize>,
}

#[derive(Default)]
pub(crate) struct TsDemux {
    buf: Vec<u8>,
    pmt_pid: Option<u16>,
    video: Option<u16>,
    audio: Option<u16>,
    open: HashMap<u16, Pes>,
    /// The latest time read, and it unwrapped.
    clock: Option<(u64, i64)>,
    /// The latest parameter sets, for keyframes that come without them.
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    /// Why the stream cannot be shown (another codec), from its tables.
    pub(crate) problem: Option<String>,
    /// What is left out (sound in another codec).
    pub(crate) note: Option<String>,
    pub(crate) packets: u64,
    pub(crate) lost_sync: u64,
}

impl TsDemux {
    /// Takes bytes (whole packets or not) and returns the media they completed.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<Media> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut at = 0;
        while self.buf.len() - at >= PACKET {
            if self.buf[at] != 0x47 {
                self.lost_sync += 1;
                at += 1;
                continue;
            }
            let p: [u8; PACKET] = self.buf[at..at + PACKET].try_into().unwrap();
            at += PACKET;
            self.packet(&p, &mut out);
        }
        self.buf.drain(..at);
        out
    }

    /// Whether anything looked like a transport stream yet.
    pub(crate) fn has_tables(&self) -> bool {
        self.pmt_pid.is_some()
    }

    fn packet(&mut self, p: &[u8; PACKET], out: &mut Vec<Media>) {
        self.packets += 1;
        if p[1] & 0x80 != 0 {
            // The sender marked it damaged.
            return;
        }
        let start = p[1] & 0x40 != 0;
        let pid = u16::from_be_bytes([p[1] & 0x1f, p[2]]);
        if pid == NULL_PID {
            return;
        }
        let control = (p[3] >> 4) & 3;
        let mut i = 4;
        let mut random_access = false;
        if control & 2 != 0 {
            let len = p[4] as usize;
            random_access = len > 0 && p[5] & 0x40 != 0;
            i += 1 + len;
        }
        if control & 1 == 0 || i >= PACKET {
            return;
        }
        let payload = &p[i..];
        if pid == PAT_PID {
            if start {
                self.pat(payload);
            }
        } else if Some(pid) == self.pmt_pid {
            if start {
                self.pmt(payload);
            }
        } else if Some(pid) == self.video || Some(pid) == self.audio {
            self.pes(pid, start, random_access, payload, out);
        }
    }

    /// A table section from the start of a packet's payload, its CRC checked.
    fn section(payload: &[u8]) -> Option<&[u8]> {
        let pointer = *payload.first()? as usize;
        let s = payload.get(1 + pointer..)?;
        if s.len() < 3 {
            return None;
        }
        let length = u16::from_be_bytes([s[1] & 0x0f, s[2]]) as usize;
        let s = s.get(..3 + length)?;
        (length >= 9 && crc32(s) == 0).then_some(s)
    }

    fn pat(&mut self, payload: &[u8]) {
        let Some(s) = Self::section(payload).filter(|s| s[0] == 0x00) else {
            return;
        };
        let entries = &s[8..s.len() - 4];
        let pmt = entries.as_chunks::<4>().0.iter().find_map(|e| {
            let program = u16::from_be_bytes([e[0], e[1]]);
            (program != 0).then(|| u16::from_be_bytes([e[2] & 0x1f, e[3]]))
        });
        if pmt.is_some() && pmt != self.pmt_pid {
            self.pmt_pid = pmt;
            self.video = None;
            self.audio = None;
            self.open.clear();
        }
    }

    fn pmt(&mut self, payload: &[u8]) {
        let Some(s) = Self::section(payload).filter(|s| s[0] == 0x02 && s.len() >= 16) else {
            return;
        };
        let info = u16::from_be_bytes([s[10] & 0x0f, s[11]]) as usize;
        let end = s.len() - 4;
        let mut at = 12 + info;
        let mut streams = Vec::new();
        while at + 5 <= end {
            let kind = s[at];
            let pid = u16::from_be_bytes([s[at + 1] & 0x1f, s[at + 2]]);
            let es_info = u16::from_be_bytes([s[at + 3] & 0x0f, s[at + 4]]) as usize;
            streams.push((kind, pid));
            at += 5 + es_info;
        }
        let video = streams.iter().find(|(k, _)| *k == H264).map(|s| s.1);
        let audio = streams.iter().find(|(k, _)| *k == AAC_ADTS).map(|s| s.1);
        if video != self.video || audio != self.audio {
            self.open.clear();
        }
        self.video = video;
        self.audio = audio;
        self.problem = match video {
            Some(_) => None,
            None => Some(match streams.iter().find_map(|(k, _)| video_name(*k)) {
                Some(name) => format!(
                    "the picture is {name}, which Anchor Watch cannot take: set the sender to H.264"
                ),
                None => "the stream has no H.264 picture".into(),
            }),
        };
        self.note = match audio {
            Some(_) => None,
            None => streams.iter().find_map(|(k, _)| audio_name(*k)).map(|name| {
                format!("the sound is {name}, which Anchor Watch cannot play: set the sender's audio to AAC")
            }),
        };
    }

    fn pes(
        &mut self,
        pid: u16,
        start: bool,
        random_access: bool,
        payload: &[u8],
        out: &mut Vec<Media>,
    ) {
        if start {
            if let Some(done) = self.open.remove(&pid) {
                self.finish(pid, done, out);
            }
            if payload.len() < 9 || payload[..3] != [0, 0, 1] {
                return;
            }
            let length = u16::from_be_bytes([payload[4], payload[5]]) as usize;
            let flags = payload[7] >> 6;
            let header = 9 + payload[8] as usize;
            let pts = (flags & 2 != 0)
                .then(|| payload.get(9..14).map(read_time))
                .flatten();
            let dts = (flags == 3)
                .then(|| payload.get(14..19).map(read_time))
                .flatten();
            let expected = (length > 0).then(|| length.saturating_sub(3 + payload[8] as usize));
            let pes = Pes {
                pts,
                dts,
                random_access,
                data: payload.get(header..).unwrap_or_default().to_vec(),
                expected,
            };
            self.collect(pid, pes, out);
        } else if let Some(mut pes) = self.open.remove(&pid) {
            pes.data.extend_from_slice(payload);
            self.collect(pid, pes, out);
        }
    }

    /// Keeps a PES packet open until it is whole (if its length is known).
    fn collect(&mut self, pid: u16, pes: Pes, out: &mut Vec<Media>) {
        if pes.data.len() > MAX_PES {
            return;
        }
        if pes.expected.is_some_and(|e| pes.data.len() >= e) {
            self.finish(pid, pes, out);
        } else {
            self.open.insert(pid, pes);
        }
    }

    fn finish(&mut self, pid: u16, mut pes: Pes, out: &mut Vec<Media>) {
        if let Some(e) = pes.expected {
            pes.data.truncate(e);
        }
        let Some(raw) = pes.pts.or(pes.dts) else {
            return;
        };
        let time_us = self.unwrap(raw) * 100 / 9;
        if Some(pid) == self.video {
            if let Some(media) = self.picture(pes.data, pes.random_access, time_us) {
                out.push(media);
            }
        } else if pes.data.len() >= 7 && pes.data[0] == 0xff && pes.data[1] & 0xf0 == 0xf0 {
            out.push(Media::Aac {
                data: pes.data.into(),
                time_us,
                config: AacConfig::Adts,
            });
        }
    }

    fn picture(&mut self, au: Vec<u8>, random_access: bool, time_us: i64) -> Option<Media> {
        let mut idr = false;
        let mut has_sps = false;
        for unit in h264::nal_units(&au) {
            match h264::nal_type(unit) {
                NAL_IDR => idr = true,
                NAL_SPS => {
                    has_sps = true;
                    self.sps = Some(unit.to_vec());
                }
                NAL_PPS => self.pps = Some(unit.to_vec()),
                _ => {}
            }
        }
        if h264::nal_units(&au).is_empty() {
            return None;
        }
        let mut au = au;
        let mut keyframe = idr || random_access;
        if keyframe && !has_sps {
            match (&self.sps, &self.pps) {
                (Some(sps), Some(pps)) => {
                    let mut with = Vec::with_capacity(au.len() + sps.len() + pps.len() + 8);
                    for set in [sps, pps] {
                        with.extend([0, 0, 0, 1]);
                        with.extend(set);
                    }
                    with.extend(au);
                    au = with;
                }
                // A decoder cannot start here without them.
                _ => keyframe = false,
            }
        }
        Some(Media::H264 {
            data: Arc::from(au),
            time_us,
            keyframe,
        })
    }

    /// A 33-bit time followed across its wrap (and small steps back, as B-frames make).
    fn unwrap(&mut self, raw: u64) -> i64 {
        let extended = match self.clock {
            None => raw as i64,
            Some((last_raw, last)) => {
                let d = raw.wrapping_sub(last_raw) & MASK_33;
                let d = if d >= 1 << 32 {
                    d as i64 - (1 << 33)
                } else {
                    d as i64
                };
                last + d
            }
        };
        self.clock = Some((raw, extended));
        extended
    }
}

fn read_time(b: &[u8]) -> u64 {
    ((b[0] as u64 >> 1) & 7) << 30
        | (b[1] as u64) << 22
        | (b[2] as u64 >> 1) << 15
        | (b[3] as u64) << 7
        | b[4] as u64 >> 1
}

fn video_name(kind: u8) -> Option<&'static str> {
    Some(match kind {
        0x24 => "HEVC (H.265)",
        0x01 | 0x02 => "MPEG-2",
        0x10 => "MPEG-4 Part 2",
        0x33 => "VVC (H.266)",
        0x42 => "AVS",
        _ => return None,
    })
}

fn audio_name(kind: u8) -> Option<&'static str> {
    Some(match kind {
        0x03 | 0x04 => "MPEG audio (MP2 or MP3)",
        0x11 => "AAC in LATM",
        0x81 => "AC-3",
        0x87 => "E-AC-3",
        _ => return None,
    })
}
