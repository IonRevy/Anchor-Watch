//! MPEG transport stream, as SRT carries it: H.264 and AAC (with ADTS headers) in PES
//! packets, the program tables (PAT and PMT) before every keyframe and at least every
//! 250 ms, and the clock (PCR) with every picture.
//!
//! Times are 90 kHz from when the stream started. Pictures and sound are presented
//! [`DELAY`] after the clock says they arrived, so a player always has them in time.

#[cfg(feature = "test-sinks")]
use std::collections::HashMap;

use aw_proto::h264;

use crate::output::AAC_CONFIG;

pub const PACKET: usize = 188;
const PAT_PID: u16 = 0;
const PMT_PID: u16 = 0x1000;
pub const VIDEO_PID: u16 = 0x100;
pub const AUDIO_PID: u16 = 0x101;
const STREAM_H264: u8 = 0x1b;
const STREAM_AAC_ADTS: u8 = 0x0f;
/// How far presentation runs behind the clock: 200 ms.
pub const DELAY: u64 = 90 * 200;
const TABLE_INTERVAL: u64 = 90 * 250;
const AUD: [u8; 6] = [0, 0, 0, 1, 0x09, 0xf0];

#[derive(Default)]
pub struct TsMuxer {
    /// Continuity counters: PAT, PMT, video, audio.
    counters: [u8; 4],
    tables_at: Option<u64>,
}

impl TsMuxer {
    /// One picture (Annex B) that arrived at `t`. Returns whole TS packets.
    pub fn video(&mut self, annex_b: &[u8], keyframe: bool, t: u64) -> Vec<u8> {
        let mut out = Vec::with_capacity(annex_b.len() + annex_b.len() / 20 + 3 * PACKET);
        if keyframe || self.tables_at.is_none_or(|at| t >= at + TABLE_INTERVAL) {
            self.tables(&mut out);
            self.tables_at = Some(t);
        }
        // A picture starts with an access unit delimiter, as the format asks.
        let first = h264::nal_spans(annex_b).next();
        let has_aud = first.is_some_and(|unit| unit.kind == h264::NAL_AUD);
        let mut pes = pes_header(0xe0, None, t + DELAY);
        if !has_aud {
            pes.extend(AUD);
        }
        pes.extend(annex_b);
        self.packetize(&mut out, 2, VIDEO_PID, &pes, Some(t * 300), keyframe);
        out
    }

    /// One raw AAC frame whose first sample is at `t`.
    pub fn audio(&mut self, raw: &[u8], t: u64) -> Vec<u8> {
        let mut out = Vec::with_capacity(raw.len() + 2 * PACKET);
        let frame = adts(raw);
        let mut pes = pes_header(0xc0, Some(frame.len()), t + DELAY);
        pes.extend(frame);
        self.packetize(&mut out, 3, AUDIO_PID, &pes, None, false);
        out
    }

    fn tables(&mut self, out: &mut Vec<u8>) {
        let mut pat = Vec::new();
        pat.extend(1u16.to_be_bytes()); // program 1
        pat.extend((0xe000 | PMT_PID).to_be_bytes());
        self.section(out, 0, PAT_PID, &section(0x00, 1, &pat));
        let mut pmt = Vec::new();
        pmt.extend((0xe000 | VIDEO_PID).to_be_bytes()); // the clock is on the video
        pmt.extend(0xf000u16.to_be_bytes()); // no program descriptors
        for (kind, pid) in [(STREAM_H264, VIDEO_PID), (STREAM_AAC_ADTS, AUDIO_PID)] {
            pmt.push(kind);
            pmt.extend((0xe000 | pid).to_be_bytes());
            pmt.extend(0xf000u16.to_be_bytes());
        }
        self.section(out, 1, PMT_PID, &section(0x02, 1, &pmt));
    }

    /// A table in one packet: pointer field, section, then 0xff to the end.
    fn section(&mut self, out: &mut Vec<u8>, counter: usize, pid: u16, section: &[u8]) {
        let start = out.len();
        out.extend([
            0x47,
            0x40 | (pid >> 8) as u8,
            pid as u8,
            0x10 | self.counters[counter],
        ]);
        self.counters[counter] = (self.counters[counter] + 1) & 0x0f;
        out.push(0);
        out.extend(section);
        out.resize(start + PACKET, 0xff);
    }

    /// A PES packet over as many TS packets as it needs; the first carries the clock
    /// (`pcr`, 27 MHz) and whether a decoder can start there.
    fn packetize(
        &mut self,
        out: &mut Vec<u8>,
        counter: usize,
        pid: u16,
        mut data: &[u8],
        pcr: Option<u64>,
        random_access: bool,
    ) {
        let mut first = true;
        loop {
            // The adaptation field, after its length byte.
            let mut field = Vec::new();
            if first && (pcr.is_some() || random_access) {
                field.push(
                    if random_access { 0x40 } else { 0 } | if pcr.is_some() { 0x10 } else { 0 },
                );
                if let Some(pcr) = pcr {
                    field.extend(pcr_bytes(pcr));
                }
            }
            let mut has_field = !field.is_empty();
            let room = 184 - if has_field { 1 + field.len() } else { 0 };
            let take = data.len().min(room);
            if take < room {
                // Stuffing fills the last packet.
                let short = room - take;
                if has_field {
                    field.extend(std::iter::repeat_n(0xff, short));
                } else {
                    has_field = true;
                    if short > 1 {
                        field.push(0);
                        field.extend(std::iter::repeat_n(0xff, short - 2));
                    }
                }
            }
            out.push(0x47);
            out.push(if first { 0x40 } else { 0 } | (pid >> 8) as u8 & 0x1f);
            out.push(pid as u8);
            out.push(if has_field { 0x30 } else { 0x10 } | self.counters[counter]);
            self.counters[counter] = (self.counters[counter] + 1) & 0x0f;
            if has_field {
                out.push(field.len() as u8);
                out.extend(&field);
            }
            out.extend(&data[..take]);
            data = &data[take..];
            first = false;
            if data.is_empty() {
                break;
            }
        }
    }
}

/// A PES header with a presentation time; `length` of what follows, if it fits (video
/// says 0: unbounded).
fn pes_header(stream_id: u8, length: Option<usize>, pts: u64) -> Vec<u8> {
    let after = length.map_or(0, |l| l + 8);
    let after = if after > u16::MAX as usize { 0 } else { after };
    let mut h = vec![0, 0, 1, stream_id];
    h.extend((after as u16).to_be_bytes());
    h.extend([0x84, 0x80, 5]); // aligned; a PTS
    h.extend(timestamp(0x20, pts));
    h
}

/// A 33-bit time in the PES form: 4 bits of prefix, then 3 + 15 + 15 bits with markers.
pub(crate) fn timestamp(prefix: u8, t: u64) -> [u8; 5] {
    let t = t & ((1 << 33) - 1);
    [
        prefix | ((t >> 29) as u8 & 0x0e) | 1,
        (t >> 22) as u8,
        ((t >> 14) as u8 & 0xfe) | 1,
        (t >> 7) as u8,
        ((t << 1) as u8 & 0xfe) | 1,
    ]
}

fn pcr_bytes(pcr: u64) -> [u8; 6] {
    let base = (pcr / 300) & ((1 << 33) - 1);
    let ext = pcr % 300;
    [
        (base >> 25) as u8,
        (base >> 17) as u8,
        (base >> 9) as u8,
        (base >> 1) as u8,
        ((base & 1) << 7) as u8 | 0x7e | (ext >> 8) as u8,
        ext as u8,
    ]
}

/// A raw AAC frame with its ADTS header, from [`AAC_CONFIG`].
pub fn adts(raw: &[u8]) -> Vec<u8> {
    let object = AAC_CONFIG[0] >> 3;
    let rate = ((AAC_CONFIG[0] & 7) << 1) | (AAC_CONFIG[1] >> 7);
    let channels = (AAC_CONFIG[1] >> 3) & 0x0f;
    let len = raw.len() + 7;
    let mut f = vec![
        0xff,
        0xf1, // MPEG-4, no CRC
        ((object - 1) << 6) | (rate << 2) | (channels >> 2),
        ((channels & 3) << 6) | (len >> 11) as u8,
        (len >> 3) as u8,
        ((len & 7) << 5) as u8 | 0x1f,
        0xfc,
    ];
    f.extend(raw);
    f
}

/// A table section with its CRC.
pub(crate) fn section(table_id: u8, id: u16, body: &[u8]) -> Vec<u8> {
    let length = 5 + body.len() + 4;
    let mut s = vec![table_id, 0xb0 | (length >> 8) as u8, length as u8];
    s.extend(id.to_be_bytes());
    s.extend([0xc1, 0, 0]); // version 0, current; section 0 of 0
    s.extend(body);
    let crc = crc32(&s);
    s.extend(crc.to_be_bytes());
    s
}

/// CRC-32 as MPEG uses it (not reflected, no final XOR).
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= (b as u32) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// One PES packet read back.
#[cfg(feature = "test-sinks")]
#[derive(Debug, Clone)]
pub struct Pes {
    pub pid: u16,
    pub pts: Option<u64>,
    /// A decoder can start here (the adaptation field said so).
    pub random_access: bool,
    pub payload: Vec<u8>,
}

/// Reads a transport stream back into PES packets, for the SRT test server: checks sync
/// bytes, continuity and table CRCs as it goes.
#[cfg(feature = "test-sinks")]
#[derive(Default)]
pub struct TsReader {
    buf: Vec<u8>,
    counters: HashMap<u16, u8>,
    open: Vec<Pes>,
    pub tables: u64,
    pub bad_tables: u64,
    pub continuity_errors: u64,
    pub lost_sync: u64,
    /// Stream types from the PMT, by PID.
    pub streams: Vec<(u16, u8)>,
}

#[cfg(feature = "test-sinks")]
impl TsReader {
    /// Takes bytes (whole packets or not) and returns the PES packets they completed.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Pes> {
        self.buf.extend_from_slice(bytes);
        let mut done = Vec::new();
        let mut at = 0;
        while self.buf.len() - at >= PACKET {
            if self.buf[at] != 0x47 {
                self.lost_sync += 1;
                at += 1;
                continue;
            }
            let p: [u8; PACKET] = self.buf[at..at + PACKET].try_into().unwrap();
            at += PACKET;
            self.packet(&p, &mut done);
        }
        self.buf.drain(..at);
        done
    }

    fn packet(&mut self, p: &[u8; PACKET], done: &mut Vec<Pes>) {
        let start = p[1] & 0x40 != 0;
        let pid = u16::from_be_bytes([p[1] & 0x1f, p[2]]);
        let control = (p[3] >> 4) & 3;
        let counter = p[3] & 0x0f;
        if control & 1 != 0
            && let Some(last) = self.counters.insert(pid, counter)
            && counter != (last + 1) & 0x0f
        {
            self.continuity_errors += 1;
        }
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
        if pid == PAT_PID || pid == PMT_PID {
            if start {
                self.table(pid, payload);
            }
            return;
        }
        if start {
            if let Some(pos) = self.open.iter().position(|o| o.pid == pid) {
                done.push(self.open.swap_remove(pos));
            }
            if payload.len() < 9 || payload[..3] != [0, 0, 1] {
                return;
            }
            let header = 9 + payload[8] as usize;
            let pts = (payload[7] & 0x80 != 0 && payload.len() >= 14).then(|| {
                let b = &payload[9..14];
                ((b[0] as u64 >> 1) & 7) << 30
                    | (b[1] as u64) << 22
                    | (b[2] as u64 >> 1) << 15
                    | (b[3] as u64) << 7
                    | b[4] as u64 >> 1
            });
            self.open.push(Pes {
                pid,
                pts,
                random_access,
                payload: payload.get(header..).unwrap_or_default().to_vec(),
            });
        } else if let Some(o) = self.open.iter_mut().find(|o| o.pid == pid) {
            o.payload.extend_from_slice(payload);
        }
    }

    fn table(&mut self, pid: u16, payload: &[u8]) {
        let pointer = payload[0] as usize;
        let Some(s) = payload.get(1 + pointer..) else {
            return;
        };
        if s.len() < 3 {
            return;
        }
        let length = (u16::from_be_bytes([s[1] & 0x0f, s[2]])) as usize;
        // Every table has at least 5 header bytes and the 4-byte CRC after its length.
        if length < 9 {
            self.bad_tables += 1;
            return;
        }
        let Some(s) = s.get(..3 + length) else {
            self.bad_tables += 1;
            return;
        };
        if crc32(s) != 0 {
            self.bad_tables += 1;
            return;
        }
        self.tables += 1;
        // A PMT has 12 header bytes before its streams.
        if pid == PMT_PID && s[0] == 0x02 && s.len() >= 16 {
            let info = (u16::from_be_bytes([s[10] & 0x0f, s[11]])) as usize;
            let mut at = 12 + info;
            self.streams.clear();
            while at + 5 <= s.len() - 4 {
                let kind = s[at];
                let es_pid = u16::from_be_bytes([s[at + 1] & 0x1f, s[at + 2]]);
                let es_info = (u16::from_be_bytes([s[at + 3] & 0x0f, s[at + 4]])) as usize;
                self.streams.push((es_pid, kind));
                at += 5 + es_info;
            }
        }
    }

    /// The PES packets still open (the last of each stream).
    pub fn finish(&mut self) -> Vec<Pes> {
        std::mem::take(&mut self.open)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mpeg_crc_matches_its_check_value() {
        assert_eq!(crc32(b"123456789"), 0x0376_e6e7);
    }

    #[test]
    fn times_are_written_as_the_format_says() {
        // 33 bits all set, and a time PCR can carry with its 27 MHz part.
        assert_eq!(
            timestamp(0x20, (1 << 33) - 1),
            [0x2f, 0xff, 0xff, 0xff, 0xff]
        );
        assert_eq!(timestamp(0x20, 0), [0x21, 0, 1, 0, 1]);
        assert_eq!(pcr_bytes(1), [0, 0, 0, 0, 0x7e, 1]);
        assert_eq!(pcr_bytes(300 * 3), [0, 0, 0, 1, 0xfe, 0]);
    }

    #[test]
    fn adts_headers_say_aac_lc_at_48_khz_in_stereo() {
        let f = adts(&[0u8; 100]);
        assert_eq!(&f[..7], &[0xff, 0xf1, 0x4c, 0x80, 0x0d, 0x7f, 0xfc]);
        assert_eq!(f.len(), 107);
    }

    /// One table packet: pointer field, `section`, then 0xff to the end.
    fn table_packet(pid: u16, section: &[u8]) -> Vec<u8> {
        let mut p = vec![0x47, 0x40 | (pid >> 8) as u8, pid as u8, 0x10, 0];
        p.extend(section);
        p.resize(PACKET, 0xff);
        p
    }

    #[test]
    fn a_forged_short_table_is_counted_bad_rather_than_read_past_its_end() {
        for body in 0..5 {
            // Too short to be a table, yet its CRC checks out.
            let length = body + 4;
            let mut s = vec![0x02, 0xb0 | (length >> 8) as u8, length as u8];
            s.extend(std::iter::repeat_n(0xeeu8, body));
            s.extend(crc32(&s).to_be_bytes());
            assert_eq!(crc32(&s), 0);
            let mut reader = TsReader::default();
            reader.push(&table_packet(PMT_PID, &s));
            assert_eq!(
                (reader.tables, reader.bad_tables),
                (0, 1),
                "{body} body bytes"
            );
        }
        // A PMT with nothing after its header is a table, with no streams.
        let mut reader = TsReader::default();
        reader.push(&table_packet(PMT_PID, &section(0x02, 1, &[])));
        assert_eq!((reader.tables, reader.bad_tables), (1, 0));
        assert!(reader.streams.is_empty());
        // A stream whose descriptors claim to run past the end is read only as far as
        // the table goes.
        let mut reader = TsReader::default();
        let pmt = [0xe1, 0x00, 0xf0, 0x00, STREAM_H264, 0xe1, 0x00, 0xff, 0xff];
        reader.push(&table_packet(PMT_PID, &section(0x02, 1, &pmt)));
        assert_eq!((reader.tables, reader.bad_tables), (1, 0));
        assert_eq!(reader.streams, [(0x100, STREAM_H264)]);
    }

    #[test]
    fn what_is_muxed_reads_back() {
        let mut mux = TsMuxer::default();
        let mut reader = TsReader::default();
        let mut stream = Vec::new();
        let sps = aw_proto::h264::testing::sps(100, 1920, 1080);
        let mut key = vec![0, 0, 0, 1];
        key.extend(&sps);
        key.extend([0, 0, 0, 1, 0x65]);
        key.extend((0..50_000).map(|i| (i % 251) as u8 | 1));
        let delta = [0, 0, 0, 1, 0x41, 9, 9, 9];
        stream.extend(mux.video(&key, true, 0));
        stream.extend(mux.audio(&[1u8; 300], 0));
        for n in 1..30u64 {
            stream.extend(mux.video(&delta, false, n * 1500));
            stream.extend(mux.audio(&vec![n as u8; 183 + n as usize], n * 1920));
        }
        assert_eq!(stream.len() % PACKET, 0);
        let mut pes = Vec::new();
        for piece in stream.chunks(1316) {
            pes.extend(reader.push(piece));
        }
        pes.extend(reader.finish());
        assert_eq!((reader.lost_sync, reader.continuity_errors), (0, 0));
        assert_eq!(
            (reader.tables, reader.bad_tables),
            (4, 0),
            "PAT and PMT, twice"
        );
        assert_eq!(
            reader.streams,
            [(VIDEO_PID, STREAM_H264), (AUDIO_PID, STREAM_AAC_ADTS)]
        );
        let video: Vec<_> = pes.iter().filter(|p| p.pid == VIDEO_PID).collect();
        let audio: Vec<_> = pes.iter().filter(|p| p.pid == AUDIO_PID).collect();
        assert_eq!((video.len(), audio.len()), (30, 30));
        assert!(video[0].random_access && !video[1].random_access);
        let mut want = AUD.to_vec();
        want.extend(&key);
        assert_eq!(
            video[0].payload, want,
            "the keyframe whole, after a delimiter"
        );
        assert_eq!(video[3].pts, Some(3 * 1500 + DELAY));
        assert_eq!(audio[5].pts, Some(5 * 1920 + DELAY));
        assert_eq!(audio[5].payload, adts(&[5u8; 188]));
    }
}
