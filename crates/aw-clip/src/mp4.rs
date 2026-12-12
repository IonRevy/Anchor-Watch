//! A small MP4 (ISO BMFF) writer for clips: one video track (H.264 or HEVC) and any number of AAC tracks.
//!
//! Samples go into `mdat` as they come; `moov` with the sample tables follows at the end.
//! Every track gets an edit list, which is how a clip starts exactly at its in point
//! although its video starts at the keyframe before, and how the AAC encoder's priming is
//! skipped. A track can switch sample descriptions part-way (the host changed quality, so
//! the stream has a new SPS).

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

/// The movie's own timescale: milliseconds.
const MOVIE_TIMESCALE: u32 = 1000;
/// Seconds from 1904 (MP4's epoch) to 1970.
const EPOCH_1904: u64 = 2_082_844_800;

/// One H.264 sample description: parameter sets and picture size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvcEntry {
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// One HEVC sample description: parameter sets, and what the sequence parameter set says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HevcEntry {
    pub vps: Vec<u8>,
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
    pub about: aw_proto::hevc::Sps,
}

/// A video track's sample description, of either kind the app records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoEntry {
    Avc(AvcEntry),
    Hevc(HevcEntry),
}

impl From<AvcEntry> for VideoEntry {
    fn from(entry: AvcEntry) -> Self {
        Self::Avc(entry)
    }
}

impl From<HevcEntry> for VideoEntry {
    fn from(entry: HevcEntry) -> Self {
        Self::Hevc(entry)
    }
}

impl VideoEntry {
    fn size(&self) -> (u32, u32) {
        match self {
            Self::Avc(e) => (e.width, e.height),
            Self::Hevc(e) => (e.about.width, e.about.height),
        }
    }

    /// The parameter sets, each with what it is called in a refusal.
    fn sets(&self) -> Vec<(&[u8], &'static str)> {
        match self {
            Self::Avc(e) => vec![(&e.sps, "sequence"), (&e.pps, "picture")],
            Self::Hevc(e) => vec![(&e.vps, "video"), (&e.sps, "sequence"), (&e.pps, "picture")],
        }
    }
}

pub struct AudioConfig {
    /// Shown by players that list tracks.
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// The AudioSpecificConfig.
    pub specific_config: Vec<u8>,
    pub bitrate: u32,
}

enum Kind {
    Video { entries: Vec<VideoEntry> },
    Audio(AudioConfig),
}

struct Sample {
    offset: u64,
    size: u32,
    duration: u32,
    sync: bool,
    /// 1-based sample description.
    entry: u32,
}

struct Track {
    kind: Kind,
    timescale: u32,
    samples: Vec<Sample>,
    /// Media time the edit list skips at the start, in the track's timescale.
    skip: u64,
}

pub struct Mp4Writer {
    out: BufWriter<File>,
    written: u64,
    mdat_at: u64,
    tracks: Vec<Track>,
}

impl Mp4Writer {
    pub fn create(path: &Path) -> Result<Self> {
        let file =
            File::create(path).with_context(|| format!("could not create {}", path.display()))?;
        let mut writer = Self {
            out: BufWriter::with_capacity(1 << 20, file),
            written: 0,
            mdat_at: 0,
            tracks: Vec::new(),
        };
        let mut ftyp = Vec::new();
        bx(&mut ftyp, b"ftyp", |b| {
            b.extend_from_slice(b"isom");
            u32_(b, 0x200);
            for brand in [b"isom", b"iso2", b"avc1", b"mp41"] {
                b.extend_from_slice(brand);
            }
        });
        writer.put(&ftyp)?;
        writer.mdat_at = writer.written;
        // A 64-bit size, filled in by `finish`.
        writer.put(&[0, 0, 0, 1])?;
        writer.put(b"mdat")?;
        writer.put(&[0; 8])?;
        Ok(writer)
    }

    /// Adds the video track; `timescale` is in ticks per second (90 000 for video).
    pub fn add_video(&mut self, timescale: u32) -> usize {
        self.add(
            Kind::Video {
                entries: Vec::new(),
            },
            timescale,
        )
    }

    pub fn add_audio(&mut self, config: AudioConfig) -> usize {
        let timescale = config.sample_rate;
        self.add(Kind::Audio(config), timescale)
    }

    fn add(&mut self, kind: Kind, timescale: u32) -> usize {
        self.tracks.push(Track {
            kind,
            timescale,
            samples: Vec::new(),
            skip: 0,
        });
        self.tracks.len() - 1
    }

    /// The sample description to use from now on (1-based); a new one if it differs.
    pub fn video_entry(&mut self, track: usize, entry: impl Into<VideoEntry>) -> Result<u32> {
        let entry = entry.into();
        let Kind::Video { entries } = &mut self.tracks[track].kind else {
            bail!("track {track} is not video");
        };
        // The avcC and hvcC boxes write each parameter set's length and the picture
        // size in two bytes, so anything bigger would come out as a different number
        // and the file would not play. The parameter sets came over the network, so
        // check first.
        for (set, name) in entry.sets() {
            let least = if name == "sequence" { 4 } else { 1 };
            if set.len() < least || set.len() > usize::from(u16::MAX) {
                bail!("the stream's {name} parameter set cannot be written to an MP4");
            }
        }
        let (width, height) = entry.size();
        if !(1..=u32::from(u16::MAX)).contains(&width)
            || !(1..=u32::from(u16::MAX)).contains(&height)
        {
            bail!("the stream's picture size cannot be written to an MP4");
        }
        if let Some(i) = entries.iter().rposition(|e| *e == entry) {
            return Ok(i as u32 + 1);
        }
        entries.push(entry);
        Ok(entries.len() as u32)
    }

    /// Skips `media_time` at the start of `track` (in its timescale) when playing.
    pub fn set_skip(&mut self, track: usize, media_time: u64) {
        self.tracks[track].skip = media_time;
    }

    /// Appends one sample. `entry` is the sample description (1-based; audio has one).
    pub fn write_sample(
        &mut self,
        track: usize,
        data: &[u8],
        duration: u32,
        sync: bool,
        entry: u32,
    ) -> Result<()> {
        let offset = self.written;
        self.put(data)?;
        self.tracks[track].samples.push(Sample {
            offset,
            size: data.len() as u32,
            duration,
            sync,
            entry,
        });
        Ok(())
    }

    /// Writes the sample tables. `duration_ms` is how long the clip plays. Returns the
    /// file's size.
    pub fn finish(mut self, duration_ms: u64) -> Result<u64> {
        let mdat_size = self.written - self.mdat_at;
        let created = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            + EPOCH_1904;
        let mut moov = Vec::new();
        bx(&mut moov, b"moov", |b| {
            full(b, b"mvhd", 0, 0, |b| {
                u32_(b, created as u32);
                u32_(b, created as u32);
                u32_(b, MOVIE_TIMESCALE);
                u32_(b, duration_ms as u32);
                u32_(b, 0x0001_0000); // rate 1.0
                u16_(b, 0x0100); // volume 1.0
                b.extend_from_slice(&[0; 10]);
                matrix(b);
                b.extend_from_slice(&[0; 24]);
                u32_(b, self.tracks.len() as u32 + 1); // next track id
            });
            let mut first_audio = true;
            for (i, track) in self.tracks.iter().enumerate() {
                let enabled = match track.kind {
                    Kind::Video { .. } => true,
                    // Audio tracks are alternatives: players start with the first.
                    Kind::Audio(_) => std::mem::take(&mut first_audio),
                };
                write_trak(b, track, i as u32 + 1, duration_ms, created, enabled);
            }
        });
        self.put(&moov)?;
        self.out.flush()?;
        let file = self.out.get_mut();
        file.seek(SeekFrom::Start(self.mdat_at + 8))?;
        file.write_all(&mdat_size.to_be_bytes())?;
        file.flush()?;
        Ok(self.written)
    }

    fn put(&mut self, bytes: &[u8]) -> Result<()> {
        self.out.write_all(bytes)?;
        self.written += bytes.len() as u64;
        Ok(())
    }
}

fn write_trak(
    b: &mut Vec<u8>,
    track: &Track,
    id: u32,
    duration_ms: u64,
    created: u64,
    enabled: bool,
) {
    let media_duration: u64 = track.samples.iter().map(|s| s.duration as u64).sum();
    let (width, height) = match &track.kind {
        Kind::Video { entries } => entries.first().map_or((0, 0), VideoEntry::size),
        Kind::Audio(_) => (0, 0),
    };
    let is_audio = matches!(track.kind, Kind::Audio(_));
    bx(b, b"trak", |b| {
        // Flags: enabled (1) and in the movie (2).
        full(b, b"tkhd", 0, if enabled { 3 } else { 2 }, |b| {
            u32_(b, created as u32);
            u32_(b, created as u32);
            u32_(b, id);
            u32_(b, 0);
            u32_(b, duration_ms as u32);
            b.extend_from_slice(&[0; 8]);
            u16_(b, 0); // layer
            u16_(b, if is_audio { 1 } else { 0 }); // alternate group
            u16_(b, if is_audio { 0x0100 } else { 0 }); // volume
            u16_(b, 0);
            matrix(b);
            u32_(b, width << 16);
            u32_(b, height << 16);
        });
        bx(b, b"edts", |b| {
            full(b, b"elst", 0, 0, |b| {
                u32_(b, 1);
                u32_(b, duration_ms as u32);
                u32_(b, track.skip as u32);
                u32_(b, 0x0001_0000); // rate 1.0
            });
        });
        bx(b, b"mdia", |b| {
            // Video ticks at 90 kHz, so a recording past about 13 hours needs the
            // 64-bit (version 1) form of this box; shorter ones keep the usual one.
            let version = u8::from(media_duration > u64::from(u32::MAX));
            full(b, b"mdhd", version, 0, |b| {
                if version == 1 {
                    u64_(b, created);
                    u64_(b, created);
                    u32_(b, track.timescale);
                    u64_(b, media_duration);
                } else {
                    u32_(b, created as u32);
                    u32_(b, created as u32);
                    u32_(b, track.timescale);
                    u32_(b, media_duration as u32);
                }
                u16_(b, 0x55c4); // "und"
                u16_(b, 0);
            });
            let (handler, name) = match &track.kind {
                Kind::Video { .. } => (b"vide", "Video"),
                Kind::Audio(config) => (b"soun", config.name.as_str()),
            };
            full(b, b"hdlr", 0, 0, |b| {
                u32_(b, 0);
                b.extend_from_slice(handler);
                b.extend_from_slice(&[0; 12]);
                b.extend_from_slice(name.as_bytes());
                b.push(0);
            });
            bx(b, b"minf", |b| {
                if is_audio {
                    full(b, b"smhd", 0, 0, |b| u32_(b, 0));
                } else {
                    full(b, b"vmhd", 0, 1, |b| b.extend_from_slice(&[0; 8]));
                }
                bx(b, b"dinf", |b| {
                    full(b, b"dref", 0, 0, |b| {
                        u32_(b, 1);
                        full(b, b"url ", 0, 1, |_| {});
                    });
                });
                bx(b, b"stbl", |b| write_stbl(b, track));
            });
        });
    });
}

fn write_stbl(b: &mut Vec<u8>, track: &Track) {
    full(b, b"stsd", 0, 0, |b| match &track.kind {
        Kind::Video { entries } => {
            u32_(b, entries.len() as u32);
            for entry in entries {
                write_video(b, entry);
            }
        }
        Kind::Audio(config) => {
            u32_(b, 1);
            write_mp4a(b, config, track);
        }
    });
    // Durations, run-length coded.
    full(b, b"stts", 0, 0, |b| {
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for s in &track.samples {
            match runs.last_mut() {
                Some((count, delta)) if *delta == s.duration => *count += 1,
                _ => runs.push((1, s.duration)),
            }
        }
        u32_(b, runs.len() as u32);
        for (count, delta) in runs {
            u32_(b, count);
            u32_(b, delta);
        }
    });
    if matches!(track.kind, Kind::Video { .. }) {
        full(b, b"stss", 0, 0, |b| {
            let sync: Vec<u32> = (1..)
                .zip(&track.samples)
                .filter(|(_, s)| s.sync)
                .map(|(n, _)| n)
                .collect();
            u32_(b, sync.len() as u32);
            for n in sync {
                u32_(b, n);
            }
        });
    }
    // One sample per chunk; a new run wherever the sample description changes.
    full(b, b"stsc", 0, 0, |b| {
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for (i, s) in track.samples.iter().enumerate() {
            if runs.last().is_none_or(|&(_, entry)| entry != s.entry) {
                runs.push((i as u32 + 1, s.entry));
            }
        }
        u32_(b, runs.len() as u32);
        for (first_chunk, entry) in runs {
            u32_(b, first_chunk);
            u32_(b, 1);
            u32_(b, entry);
        }
    });
    full(b, b"stsz", 0, 0, |b| {
        u32_(b, 0);
        u32_(b, track.samples.len() as u32);
        for s in &track.samples {
            u32_(b, s.size);
        }
    });
    full(b, b"co64", 0, 0, |b| {
        u32_(b, track.samples.len() as u32);
        for s in &track.samples {
            b.extend_from_slice(&s.offset.to_be_bytes());
        }
    });
}

fn write_video(b: &mut Vec<u8>, entry: &VideoEntry) {
    let (width, height) = entry.size();
    let kind = match entry {
        VideoEntry::Avc(_) => b"avc1",
        // Its parameter sets are in the box, not among the samples.
        VideoEntry::Hevc(_) => b"hvc1",
    };
    bx(b, kind, |b| {
        b.extend_from_slice(&[0; 6]);
        u16_(b, 1); // data reference index
        b.extend_from_slice(&[0; 16]);
        u16_(b, width as u16);
        u16_(b, height as u16);
        u32_(b, 0x0048_0000); // 72 dpi
        u32_(b, 0x0048_0000);
        u32_(b, 0);
        u16_(b, 1); // frames per sample
        let mut name = [0u8; 32];
        let label = b"Anchor Watch";
        name[0] = label.len() as u8;
        name[1..=label.len()].copy_from_slice(label);
        b.extend_from_slice(&name);
        u16_(b, 0x0018); // depth
        u16_(b, 0xffff);
        let entry = match entry {
            VideoEntry::Avc(entry) => entry,
            VideoEntry::Hevc(entry) => return write_hvcc(b, entry),
        };
        bx(b, b"avcC", |b| {
            let sps = &entry.sps;
            b.push(1); // configuration version
            b.extend_from_slice(&sps[1..4]); // profile, compatibility, level
            b.push(0xff); // 4-byte NAL lengths
            b.push(0xe1); // one SPS
            u16_(b, sps.len() as u16);
            b.extend_from_slice(sps);
            b.push(1); // one PPS
            u16_(b, entry.pps.len() as u16);
            b.extend_from_slice(&entry.pps);
            if matches!(sps[1], 100 | 110 | 122 | 144) {
                // High profiles: 4:2:0, 8-bit, no SPS extensions.
                b.extend_from_slice(&[0xfd, 0xf8, 0xf8, 0]);
            }
        });
    });
}

fn write_hvcc(b: &mut Vec<u8>, entry: &HevcEntry) {
    let s = &entry.about;
    bx(b, b"hvcC", |b| {
        b.push(1); // configuration version
        b.push(s.profile_space << 6 | u8::from(s.high_tier) << 5 | (s.profile_idc & 0x1f));
        u32_(b, s.compatibility);
        b.extend_from_slice(&s.constraints);
        b.push(s.level_idc);
        u16_(b, 0xf000); // no minimum spatial segmentation
        b.push(0xfc); // no parallelism said
        b.push(0xfc | (s.chroma_format_idc & 3));
        b.push(0xf8 | (s.bit_depth_luma_minus8 & 7));
        b.push(0xf8 | (s.bit_depth_chroma_minus8 & 7));
        u16_(b, 0); // no average frame rate said
        // No constant frame rate said, the layers, whether they nest, 4-byte NAL lengths.
        b.push((s.temporal_layers & 7) << 3 | u8::from(s.temporal_id_nested) << 2 | 3);
        b.push(3); // three arrays: VPS, SPS, PPS
        for (kind, set) in [(aw_proto::hevc::NAL_VPS, &entry.vps), (aw_proto::hevc::NAL_SPS, &entry.sps), (aw_proto::hevc::NAL_PPS, &entry.pps)] {
            b.push(0x80 | kind); // all of this kind are here
            u16_(b, 1);
            u16_(b, set.len() as u16);
            b.extend_from_slice(set);
        }
    });
}

fn write_mp4a(b: &mut Vec<u8>, config: &AudioConfig, track: &Track) {
    let largest = track.samples.iter().map(|s| s.size).max().unwrap_or(0);
    bx(b, b"mp4a", |b| {
        b.extend_from_slice(&[0; 6]);
        u16_(b, 1); // data reference index
        b.extend_from_slice(&[0; 8]);
        u16_(b, config.channels);
        u16_(b, 16); // sample size
        u32_(b, 0);
        u32_(b, config.sample_rate << 16);
        full(b, b"esds", 0, 0, |b| {
            let mut decoder_config = vec![0x40, 0x15]; // MPEG-4 audio, audio stream
            decoder_config.extend_from_slice(&largest.to_be_bytes()[1..]); // buffer size
            decoder_config.extend_from_slice(&config.bitrate.to_be_bytes()); // max
            decoder_config.extend_from_slice(&config.bitrate.to_be_bytes()); // average
            descriptor(&mut decoder_config, 0x05, &config.specific_config);
            let mut es = vec![0, 0, 0]; // ES id, flags
            descriptor(&mut es, 0x04, &decoder_config);
            descriptor(&mut es, 0x06, &[0x02]); // SL config: predefined for MP4
            descriptor(b, 0x03, &es);
        });
    });
}

fn descriptor(b: &mut Vec<u8>, tag: u8, body: &[u8]) {
    b.push(tag);
    // Four-byte length form, which every reader accepts.
    let len = body.len() as u32;
    b.extend_from_slice(&[
        0x80 | (len >> 21 & 0x7f) as u8,
        0x80 | (len >> 14 & 0x7f) as u8,
        0x80 | (len >> 7 & 0x7f) as u8,
        (len & 0x7f) as u8,
    ]);
    b.extend_from_slice(body);
}

fn matrix(b: &mut Vec<u8>) {
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        u32_(b, v);
    }
}

fn bx(b: &mut Vec<u8>, kind: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) {
    let start = b.len();
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(kind);
    body(b);
    let size = (b.len() - start) as u32;
    b[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

fn full(b: &mut Vec<u8>, kind: &[u8; 4], version: u8, flags: u32, body: impl FnOnce(&mut Vec<u8>)) {
    bx(b, kind, |b| {
        b.push(version);
        b.extend_from_slice(&flags.to_be_bytes()[1..]);
        body(b);
    });
}

fn u16_(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_be_bytes());
}

fn u32_(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_be_bytes());
}

fn u64_(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_be_bytes());
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::h264;

    /// A parsed box: its type, where its body starts, and its children if it has any.
    #[derive(Debug)]
    pub(crate) struct Atom {
        pub kind: String,
        pub body: std::ops::Range<usize>,
        pub children: Vec<Atom>,
    }

    impl Atom {
        pub fn find(&self, path: &str) -> Option<&Atom> {
            let mut atom = self;
            for kind in path.split('/') {
                atom = atom.children.iter().find(|a| a.kind == kind)?;
            }
            Some(atom)
        }

        pub fn all(&self, kind: &str) -> Vec<&Atom> {
            self.children.iter().filter(|a| a.kind == kind).collect()
        }
    }

    const CONTAINERS: [&str; 8] = [
        "moov", "trak", "edts", "mdia", "minf", "dinf", "stbl", "udta",
    ];

    pub(crate) fn parse(data: &[u8], range: std::ops::Range<usize>) -> Vec<Atom> {
        let mut atoms = Vec::new();
        let mut at = range.start;
        while at + 8 <= range.end {
            let mut size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
            let kind = String::from_utf8_lossy(&data[at + 4..at + 8]).into_owned();
            let mut header = 8;
            if size == 1 {
                size = u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap()) as usize;
                header = 16;
            }
            assert!(
                size >= header && at + size <= range.end,
                "box {kind} overruns"
            );
            let body = at + header..at + size;
            let children = if CONTAINERS.contains(&kind.as_str()) {
                parse(data, body.clone())
            } else {
                Vec::new()
            };
            atoms.push(Atom {
                kind,
                body,
                children,
            });
            at += size;
        }
        assert_eq!(at, range.end, "boxes do not fill their parent");
        atoms
    }

    pub(crate) fn u32_at(data: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(data[at..at + 4].try_into().unwrap())
    }

    fn temp_file(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("aw-mp4-{}-{name}.mp4", std::process::id()))
    }

    #[test]
    fn a_clip_has_consistent_sample_tables() {
        let path = temp_file("tables");
        let mut w = Mp4Writer::create(&path).unwrap();
        let video = w.add_video(90_000);
        let audio = w.add_audio(AudioConfig {
            name: "Desktop".into(),
            sample_rate: 48_000,
            channels: 2,
            specific_config: vec![0x11, 0x90],
            bitrate: 192_000,
        });
        let first = w
            .video_entry(
                video,
                AvcEntry {
                    sps: h264::testing::sps(100, 1920, 1080),
                    pps: vec![0x68, 0xce, 0x3c, 0x80],
                    width: 1920,
                    height: 1080,
                },
            )
            .unwrap();
        for i in 0..10u8 {
            w.write_sample(video, &[0, 0, 0, 1, i], 1500, i == 0, first)
                .unwrap();
            w.write_sample(audio, &[i; 20], 1024, true, 1).unwrap();
        }
        // The host changed quality: a new description from the next keyframe on.
        let second = w
            .video_entry(
                video,
                AvcEntry {
                    sps: h264::testing::sps(100, 1280, 720),
                    pps: vec![0x68, 0xce, 0x3c, 0x80],
                    width: 1280,
                    height: 720,
                },
            )
            .unwrap();
        assert_eq!(second, 2);
        w.write_sample(video, &[0, 0, 0, 1, 99], 3000, true, second)
            .unwrap();
        w.set_skip(video, 4500);
        w.set_skip(audio, 1024);
        let size = w.finish(150).unwrap();

        let data = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(size as usize, data.len());
        let top = parse(&data, 0..data.len());
        assert_eq!(
            top.iter().map(|a| a.kind.as_str()).collect::<Vec<_>>(),
            ["ftyp", "mdat", "moov"]
        );
        let moov = &top[2];
        let traks = moov.all("trak");
        assert_eq!(traks.len(), 2);

        let stbl = traks[0].find("mdia/minf/stbl").unwrap();
        let stsd = stbl.find("stsd").unwrap();
        assert_eq!(
            u32_at(&data, stsd.body.start + 4),
            2,
            "two sample descriptions"
        );
        let stss = stbl.find("stss").unwrap();
        assert_eq!(u32_at(&data, stss.body.start + 4), 2, "two keyframes");
        let stsc = stbl.find("stsc").unwrap();
        assert_eq!(u32_at(&data, stsc.body.start + 4), 2);
        assert_eq!(
            u32_at(&data, stsc.body.start + 8 + 12),
            11,
            "the 11th sample uses the new description"
        );
        // Every chunk offset points at its sample.
        let co64 = stbl.find("co64").unwrap();
        let first_offset = u64::from_be_bytes(
            data[co64.body.start + 8..co64.body.start + 16]
                .try_into()
                .unwrap(),
        );
        assert_eq!(
            &data[first_offset as usize..first_offset as usize + 5],
            &[0, 0, 0, 1, 0]
        );

        let elst = traks[0].find("edts/elst").unwrap();
        assert_eq!(
            u32_at(&data, elst.body.start + 8),
            150,
            "plays for the clip's length"
        );
        assert_eq!(
            u32_at(&data, elst.body.start + 12),
            4500,
            "from the in point"
        );
        let mdhd = traks[1].find("mdia/mdhd").unwrap();
        assert_eq!(u32_at(&data, mdhd.body.start + 12), 48_000);
        assert_eq!(u32_at(&data, mdhd.body.start + 16), 10 * 1024);
        let hdlr = traks[1].find("mdia/hdlr").unwrap();
        assert!(data[hdlr.body.clone()].windows(7).any(|w| w == b"Desktop"));
    }

    #[test]
    fn a_very_long_recording_gets_a_64_bit_media_duration() {
        let path = temp_file("long");
        let mut w = Mp4Writer::create(&path).unwrap();
        let video = w.add_video(90_000);
        let entry = w
            .video_entry(
                video,
                AvcEntry {
                    sps: h264::testing::sps(100, 1280, 720),
                    pps: vec![0x68, 0xce, 0x3c, 0x80],
                    width: 1280,
                    height: 720,
                },
            )
            .unwrap();
        // 50 000 one-second pictures: 4.5 billion ticks, more than 32 bits hold.
        for i in 0..50_000u32 {
            w.write_sample(video, &[0], 90_000, i == 0, entry).unwrap();
        }
        let size = w.finish(50_000_000).unwrap();
        let data = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(size as usize, data.len());
        let top = parse(&data, 0..data.len());
        let trak = &top[2].all("trak")[0];
        let mdhd = trak.find("mdia/mdhd").unwrap();
        assert_eq!(data[mdhd.body.start], 1, "version 1");
        assert_eq!(u32_at(&data, mdhd.body.start + 20), 90_000);
        let duration = u64::from_be_bytes(
            data[mdhd.body.start + 24..mdhd.body.start + 32]
                .try_into()
                .unwrap(),
        );
        assert_eq!(duration, 50_000 * 90_000);
        // The box is exactly as long as version 1 says: 4 + 8 + 8 + 4 + 8 + 2 + 2.
        assert_eq!(mdhd.body.len(), 36);
    }

    #[test]
    fn parameter_sets_and_sizes_that_do_not_fit_the_avcc_box_are_refused() {
        let path = temp_file("avcc");
        let mut w = Mp4Writer::create(&path).unwrap();
        let video = w.add_video(90_000);
        let good = AvcEntry {
            sps: h264::testing::sps(100, 1280, 720),
            pps: vec![0x68, 0xce, 0x3c, 0x80],
            width: 1280,
            height: 720,
        };
        assert_eq!(w.video_entry(video, good.clone()).unwrap(), 1);
        let bad = [
            AvcEntry {
                sps: vec![0x67, 100],
                ..good.clone()
            },
            AvcEntry {
                sps: vec![0x67; 65_536],
                ..good.clone()
            },
            AvcEntry {
                pps: Vec::new(),
                ..good.clone()
            },
            AvcEntry {
                pps: vec![0x68; 65_536],
                ..good.clone()
            },
            AvcEntry {
                width: 0,
                ..good.clone()
            },
            AvcEntry {
                width: 65_536,
                ..good.clone()
            },
            AvcEntry {
                height: 70_000,
                ..good.clone()
            },
        ];
        for entry in bad {
            assert!(w.video_entry(video, entry).is_err());
        }
        // The refused ones left no description behind.
        assert_eq!(w.video_entry(video, good).unwrap(), 1);
        drop(w);
        let _ = std::fs::remove_file(&path);
    }
}
