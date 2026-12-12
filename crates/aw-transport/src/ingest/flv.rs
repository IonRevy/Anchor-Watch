//! FLV tags as RTMP carries them, read back into media: H.264 (the AVC sequence header,
//! then pictures with their NAL units length-prefixed and a composition offset for
//! B-frames) and AAC (the AudioSpecificConfig, then raw frames).

use std::sync::Arc;

use aw_proto::h264::{self, NAL_IDR, NAL_SPS};

use super::{AacConfig, Media};

const CODEC_AVC: u8 = 7;
const CODEC_HEVC_LEGACY: u8 = 12;
const SOUND_AAC: u8 = 10;
/// Enhanced RTMP: a FourCC names the codec.
const EX_HEADER: u8 = 0x80;

#[derive(Default)]
pub(crate) struct FlvReader {
    /// NAL unit length size from the sequence header.
    length_size: usize,
    /// Parameter sets from the sequence header, in Annex B form, for keyframes.
    params: Vec<u8>,
    aac: Option<Arc<[u8]>>,
}

/// A problem with what came: `Fatal` cannot be shown at all; `Note` leaves out a part.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    Fatal(String),
    Note(String),
}

impl FlvReader {
    /// One video tag sent at `ms`.
    pub(crate) fn video(&mut self, ms: u32, tag: &[u8]) -> Result<Option<Media>, Problem> {
        let Some(&first) = tag.first() else {
            return Ok(None);
        };
        let frame_type = (first >> 4) & 0x07;
        if first & EX_HEADER != 0 {
            return self.enhanced_video(ms, frame_type, first & 0x0f, tag);
        }
        match first & 0x0f {
            CODEC_AVC => {}
            CODEC_HEVC_LEGACY => return Err(hevc()),
            other => {
                return Err(Problem::Fatal(format!(
                    "the picture is not H.264 (FLV codec {other}): set the sender's encoder to H.264"
                )));
            }
        }
        // Video info or command frames carry no picture.
        if frame_type == 5 || tag.len() < 5 {
            return Ok(None);
        }
        let cts = composition(&tag[2..5]);
        match tag[1] {
            0 => {
                self.sequence_header(&tag[5..])?;
                Ok(None)
            }
            1 => Ok(self.picture(ms, cts, frame_type == 1, &tag[5..])),
            _ => Ok(None),
        }
    }

    /// Enhanced RTMP (senders use it for HEVC and AV1, some for AVC too).
    fn enhanced_video(
        &mut self,
        ms: u32,
        frame_type: u8,
        packet_type: u8,
        tag: &[u8],
    ) -> Result<Option<Media>, Problem> {
        let Some(fourcc) = tag.get(1..5) else {
            return Ok(None);
        };
        match fourcc {
            b"avc1" => {}
            b"hvc1" => return Err(hevc()),
            b"av01" => {
                return Err(Problem::Fatal(
                    "the picture is AV1, which Anchor Watch cannot take: set the sender's encoder to H.264".into(),
                ));
            }
            other => {
                return Err(Problem::Fatal(format!(
                    "the picture is {}, which Anchor Watch cannot take: set the sender's encoder to H.264",
                    String::from_utf8_lossy(other)
                )));
            }
        }
        if frame_type == 5 {
            return Ok(None);
        }
        let body = &tag[5..];
        match packet_type {
            // Sequence start.
            0 => {
                self.sequence_header(body)?;
                Ok(None)
            }
            // Coded frames, with a composition offset.
            1 if body.len() >= 3 => {
                let cts = composition(&body[..3]);
                Ok(self.picture(ms, cts, frame_type == 1, &body[3..]))
            }
            // Coded frames, no offset.
            3 => Ok(self.picture(ms, 0, frame_type == 1, body)),
            _ => Ok(None),
        }
    }

    /// The AVCDecoderConfigurationRecord: NAL length size, SPS and PPS.
    fn sequence_header(&mut self, record: &[u8]) -> Result<(), Problem> {
        let bad = || Problem::Fatal("the sender's H.264 sequence header could not be read".into());
        if record.len() < 7 || record[0] != 1 {
            return Err(bad());
        }
        let length_size = (record[4] & 3) as usize + 1;
        if length_size == 3 {
            return Err(bad());
        }
        let mut params = Vec::new();
        let mut at = 5;
        let mut read_sets = |at: &mut usize, count: usize| -> Result<(), Problem> {
            for _ in 0..count {
                let len = record
                    .get(*at..*at + 2)
                    .map(|b| u16::from_be_bytes([b[0], b[1]]) as usize)
                    .ok_or_else(bad)?;
                let set = record.get(*at + 2..*at + 2 + len).ok_or_else(bad)?;
                params.extend([0, 0, 0, 1]);
                params.extend(set);
                *at += 2 + len;
            }
            Ok(())
        };
        let sps_count = (record[5] & 0x1f) as usize;
        at += 1;
        read_sets(&mut at, sps_count)?;
        let pps_count = *record.get(at).ok_or_else(bad)? as usize;
        at += 1;
        read_sets(&mut at, pps_count)?;
        if sps_count == 0 {
            return Err(bad());
        }
        self.length_size = length_size;
        self.params = params;
        Ok(())
    }

    /// One picture's NAL units, length-prefixed, as an Annex B access unit.
    fn picture(&mut self, ms: u32, cts: i32, key_tag: bool, body: &[u8]) -> Option<Media> {
        if self.length_size == 0 {
            // Nothing can be decoded before the sequence header.
            return None;
        }
        let mut au = Vec::with_capacity(body.len() + self.params.len() + 16);
        let mut idr = false;
        let mut has_sps = false;
        let mut at = 0;
        while at + self.length_size <= body.len() {
            let len = body[at..at + self.length_size]
                .iter()
                .fold(0usize, |n, &b| n << 8 | b as usize);
            at += self.length_size;
            let Some(unit) = body.get(at..at + len) else {
                break;
            };
            at += len;
            if unit.is_empty() {
                continue;
            }
            match h264::nal_type(unit) {
                NAL_IDR => idr = true,
                NAL_SPS => has_sps = true,
                _ => {}
            }
            au.extend([0, 0, 0, 1]);
            au.extend(unit);
        }
        if au.is_empty() {
            return None;
        }
        let keyframe = idr || key_tag;
        if keyframe && !has_sps {
            let mut with = self.params.clone();
            with.extend(au);
            au = with;
        }
        Some(Media::H264 {
            data: au.into(),
            time_us: (ms as i64 + cts as i64) * 1000,
            keyframe,
        })
    }

    /// One audio tag sent at `ms`.
    pub(crate) fn audio(&mut self, ms: u32, tag: &[u8]) -> Result<Option<Media>, Problem> {
        let Some(&first) = tag.first() else {
            return Ok(None);
        };
        let format = first >> 4;
        if format != SOUND_AAC {
            let name = match format {
                2 | 14 => "MP3",
                9 => "in a newer form",
                11 => "Speex",
                4..=6 => "Nellymoser",
                _ => "not AAC",
            };
            return Err(Problem::Note(format!(
                "the sound is {name}, which Anchor Watch cannot play: set the sender's audio to AAC"
            )));
        }
        match tag.get(1) {
            Some(0) => {
                let config = &tag[2..];
                if config.len() >= 2 {
                    self.aac = Some(config.into());
                }
                Ok(None)
            }
            Some(1) if tag.len() > 2 => Ok(self.aac.clone().map(|config| Media::Aac {
                data: tag[2..].into(),
                time_us: ms as i64 * 1000,
                config: AacConfig::Raw(config),
            })),
            _ => Ok(None),
        }
    }
}

fn hevc() -> Problem {
    Problem::Fatal(
        "the picture is HEVC (H.265), which Anchor Watch cannot take: set the sender's encoder to H.264".into(),
    )
}

/// A signed 24-bit composition offset in milliseconds.
fn composition(b: &[u8]) -> i32 {
    let v = (b[0] as i32) << 16 | (b[1] as i32) << 8 | b[2] as i32;
    (v << 8) >> 8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sequence header as senders write it, with 4-byte lengths.
    fn sequence_header(sps: &[u8], pps: &[u8]) -> Vec<u8> {
        crate::rtmp::avc_sequence_header(sps, pps)
    }

    fn tag(key: bool, cts: i32, units: &[&[u8]]) -> Vec<u8> {
        let c = cts.to_be_bytes();
        let mut t = vec![if key { 0x17 } else { 0x27 }, 1, c[1], c[2], c[3]];
        for u in units {
            t.extend((u.len() as u32).to_be_bytes());
            t.extend(*u);
        }
        t
    }

    #[test]
    fn pictures_become_annex_b_with_their_presentation_times() {
        let sps = aw_proto::h264::testing::sps(100, 1920, 1080);
        let pps = [0x68, 0xee, 0x3c, 0x80];
        let mut r = FlvReader::default();
        // A picture before the sequence header cannot be decoded.
        assert_eq!(r.video(0, &tag(false, 0, &[&[0x41, 1]])), Ok(None));
        assert_eq!(r.video(0, &sequence_header(&sps, &pps)), Ok(None));
        // I P B B with x264's composition offsets: shown at 66, 166, 100, 133 ms.
        let frames = [
            (0, true, 66, vec![0x65, 1, 2]),
            (33, false, 133, vec![0x41, 3]),
            (66, false, 34, vec![0x01, 4]),
            (100, false, 33, vec![0x01, 5]),
        ];
        let mut got = Vec::new();
        for (ms, key, cts, unit) in &frames {
            match r.video(*ms, &tag(*key, *cts, &[unit])).unwrap() {
                Some(Media::H264 {
                    data,
                    time_us,
                    keyframe,
                }) => got.push((data.to_vec(), time_us, keyframe)),
                other => panic!("{other:?}"),
            }
        }
        let times: Vec<i64> = got.iter().map(|g| g.1).collect();
        assert_eq!(times, [66_000, 166_000, 100_000, 133_000]);
        assert_eq!(
            got.iter().map(|g| g.2).collect::<Vec<_>>(),
            [true, false, false, false]
        );
        // The keyframe carries the parameter sets ahead of its slice.
        let mut want = vec![0, 0, 0, 1];
        want.extend(&sps);
        want.extend([0, 0, 0, 1]);
        want.extend(pps);
        want.extend([0, 0, 0, 1, 0x65, 1, 2]);
        assert_eq!(got[0].0, want);
        assert_eq!(got[1].0, [0, 0, 0, 1, 0x41, 3]);
        assert_eq!(super::super::h264_size(&got[0].0), Some((1920, 1080)));
        // A negative offset (some encoders shift times back).
        let back = r
            .video(200, &tag(false, -20, &[&[0x41, 9]]))
            .unwrap()
            .unwrap();
        assert_eq!(back.time_us(), 180_000);
    }

    #[test]
    fn other_codecs_are_refused_in_words() {
        let mut r = FlvReader::default();
        let hevc = [0x1c, 0, 0, 0, 0];
        assert!(matches!(r.video(0, &hevc), Err(Problem::Fatal(why)) if why.contains("HEVC")));
        let enhanced = [0x90, b'h', b'v', b'c', b'1', 0, 0];
        assert!(matches!(r.video(0, &enhanced), Err(Problem::Fatal(why)) if why.contains("HEVC")));
        let vp6 = [0x14, 0, 0];
        assert!(matches!(r.video(0, &vp6), Err(Problem::Fatal(why)) if why.contains("H.264")));
        let mp3 = [0x2f, 1, 2, 3];
        assert!(matches!(r.audio(0, &mp3), Err(Problem::Note(why)) if why.contains("MP3")));
        assert!(r.sequence_header(&[1, 2]).is_err());
        assert!(
            r.video(0, &[0x17, 0, 0, 0, 0, 1, 100, 0]).is_err(),
            "cut short"
        );
    }

    #[test]
    fn aac_frames_carry_their_configuration() {
        let mut r = FlvReader::default();
        assert_eq!(r.audio(0, &[0xaf, 1, 9, 9]), Ok(None), "no config yet");
        assert_eq!(r.audio(0, &[0xaf, 0, 0x12, 0x10]), Ok(None));
        match r.audio(21, &[0xaf, 1, 9, 9]).unwrap() {
            Some(Media::Aac {
                data,
                time_us,
                config,
            }) => {
                assert_eq!((&data[..], time_us), (&[9u8, 9][..], 21_000));
                assert_eq!(config, AacConfig::Raw(vec![0x12, 0x10].into()));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn enhanced_avc_is_read_too() {
        let sps = aw_proto::h264::testing::sps(100, 640, 360);
        let pps = [0x68, 0xee, 0x3c, 0x80];
        let mut r = FlvReader::default();
        let mut start = vec![0x90, b'a', b'v', b'c', b'1'];
        start.extend(&sequence_header(&sps, &pps)[5..]);
        assert_eq!(r.video(0, &start), Ok(None));
        let mut coded = vec![0x91, b'a', b'v', b'c', b'1', 0, 0, 40];
        coded.extend(4u32.to_be_bytes());
        coded.extend([0x65, 1, 2, 3]);
        let m = r.video(10, &coded).unwrap().unwrap();
        assert_eq!(m.time_us(), 50_000);
        assert!(matches!(m, Media::H264 { keyframe: true, .. }));
    }
}
