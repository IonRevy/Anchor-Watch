//! Reading an MP4: its video and audio tracks, and where each sample lies in the file.
//!
//! The app writes MP4 files (`mp4`), and plays them through the web view. A clip in HEVC,
//! which the web view does not decode, is taken apart here instead, so its pictures can
//! be decoded by a plugin and its sound copied as it is (`apps/desktop`'s
//! `clip_convert`).
//!
//! The file may be someone else's, so nothing in it is trusted: every size and count is
//! checked before it is used, and a file that does not add up is refused. Only what the
//! app needs is read: one video track (H.264 or HEVC), one audio track (AAC), plain
//! sample tables. A fragmented file, or one whose samples are not where its tables say,
//! is refused in words.
//!
//! The file is read through a function that gives any part of it (`read_at`), because a
//! clip in a chat is fetched a piece at a time and its index sits at its end.

use anyhow::{Context, Result, bail};

/// No index is near this large; a larger one is not read.
const LARGEST_INDEX: u64 = 64 << 20;
/// A clip has no more samples than this in a track (a day at 60 a second is five million).
const MOST_SAMPLES: usize = 10_000_000;

/// One sample: where it is in the file, how long it lasts in its track's time, and
/// whether decoding can start at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub offset: u64,
    pub size: u32,
    pub duration: u32,
    pub sync: bool,
}

/// What a video track's samples are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoKind {
    Hevc { vps: Vec<u8>, sps: Vec<u8>, pps: Vec<u8> },
    Avc,
    /// Something else, by its four letters.
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoTrack {
    pub kind: VideoKind,
    pub width: u32,
    pub height: u32,
    /// Units of time a second.
    pub timescale: u32,
    /// How many bytes each NAL unit's length takes in a sample (1, 2 or 4).
    pub length_size: usize,
    pub samples: Vec<Sample>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrack {
    pub sample_rate: u32,
    pub channels: u16,
    /// AAC's AudioSpecificConfig.
    pub specific_config: Vec<u8>,
    pub bitrate: u32,
    pub timescale: u32,
    pub samples: Vec<Sample>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Movie {
    pub video: Option<VideoTrack>,
    pub audio: Option<AudioTrack>,
}

impl VideoTrack {
    /// How long the track plays, in milliseconds.
    pub fn duration_ms(&self) -> u64 {
        let ticks: u64 = self.samples.iter().map(|s| s.duration as u64).sum();
        ticks * 1000 / self.timescale.max(1) as u64
    }
}

/// A box: its four letters and where its body is in the bytes it was found in.
struct Atom {
    kind: [u8; 4],
    body: std::ops::Range<usize>,
}

/// The boxes lying one after another in `data[range]`. Stops at one that does not fit.
fn atoms(data: &[u8], range: std::ops::Range<usize>) -> Vec<Atom> {
    let mut found = Vec::new();
    let mut at = range.start;
    while at + 8 <= range.end {
        let size = u32::from_be_bytes(data[at..at + 4].try_into().expect("four bytes")) as u64;
        let kind: [u8; 4] = data[at + 4..at + 8].try_into().expect("four bytes");
        let (header, size) = match size {
            1 if at + 16 <= range.end => (16, u64::from_be_bytes(data[at + 8..at + 16].try_into().expect("eight bytes"))),
            0 => (8, (range.end - at) as u64),
            n => (8, n),
        };
        let Some(end) = (at as u64).checked_add(size).filter(|e| *e <= range.end as u64 && size >= header as u64) else {
            break;
        };
        found.push(Atom { kind, body: at + header..end as usize });
        at = end as usize;
    }
    found
}

fn child(data: &[u8], inside: &Atom, kind: &[u8; 4]) -> Option<Atom> {
    atoms(data, inside.body.clone()).into_iter().find(|a| &a.kind == kind)
}

/// The box at the end of `path`, each step a child of the one before.
fn descend(data: &[u8], from: &Atom, path: &[&[u8; 4]]) -> Option<Atom> {
    let mut at = Atom { kind: from.kind, body: from.body.clone() };
    for kind in path {
        at = child(data, &at, kind)?;
    }
    Some(at)
}

/// Reads numbers out of a box's body, refusing to read past its end.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], body: &std::ops::Range<usize>) -> Self {
        Self { data: &data[body.clone()], at: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let bytes = self.data.get(self.at..self.at.checked_add(n).context("a box that is too large")?).context("a box ends before what it says it holds")?;
        self.at += n;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().expect("two bytes")))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().expect("four bytes")))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().expect("eight bytes")))
    }

    /// How many entries a table says it has, held to what its box can hold.
    fn count(&mut self, each: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        if n > MOST_SAMPLES || n.saturating_mul(each) > self.data.len().saturating_sub(self.at) {
            bail!("a table that says it holds more than its box does");
        }
        Ok(n)
    }
}

/// A track's samples from its tables: sizes, the chunks they lie in, how long each lasts
/// and which decoding can start at.
fn samples(data: &[u8], stbl: &Atom) -> Result<Vec<Sample>> {
    let table = |kind: &[u8; 4]| child(data, stbl, kind);
    // Sizes.
    let stsz = table(b"stsz").context("a track with no sample sizes")?;
    let mut r = Reader::new(data, &stsz.body);
    r.u32()?;
    let same = r.u32()?;
    let sizes: Vec<u32> = if same != 0 {
        let n = r.u32()? as usize;
        if n > MOST_SAMPLES {
            bail!("a track with too many samples");
        }
        vec![same; n]
    } else {
        let n = r.count(4)?;
        (0..n).map(|_| r.u32()).collect::<Result<_>>()?
    };
    // Where each chunk starts.
    let chunks: Vec<u64> = if let Some(stco) = table(b"stco") {
        let mut r = Reader::new(data, &stco.body);
        r.u32()?;
        let n = r.count(4)?;
        (0..n).map(|_| r.u32().map(u64::from)).collect::<Result<_>>()?
    } else {
        let co64 = table(b"co64").context("a track with no chunk offsets")?;
        let mut r = Reader::new(data, &co64.body);
        r.u32()?;
        let n = r.count(8)?;
        (0..n).map(|_| r.u64()).collect::<Result<_>>()?
    };
    // How many samples each chunk holds: runs of chunks that hold the same number.
    let stsc = table(b"stsc").context("a track that does not say which chunk its samples are in")?;
    let mut r = Reader::new(data, &stsc.body);
    r.u32()?;
    let n = r.count(12)?;
    let runs: Vec<(u32, u32)> = (0..n)
        .map(|_| {
            let run = (r.u32()?, r.u32()?);
            r.u32()?;
            Ok(run)
        })
        .collect::<Result<_>>()?;
    // How long each lasts: runs of samples of the same length.
    let stts = table(b"stts").context("a track with no sample times")?;
    let mut r = Reader::new(data, &stts.body);
    r.u32()?;
    let n = r.count(8)?;
    let mut durations = Vec::with_capacity(sizes.len());
    for _ in 0..n {
        let (count, delta) = (r.u32()? as usize, r.u32()?);
        if durations.len() + count > sizes.len() {
            bail!("a track whose times do not match its samples");
        }
        durations.extend(std::iter::repeat_n(delta, count));
    }
    durations.resize(sizes.len(), durations.last().copied().unwrap_or(0));
    // Which ones decoding can start at; none said, every one.
    let sync: Option<Vec<u32>> = match table(b"stss") {
        Some(stss) => {
            let mut r = Reader::new(data, &stss.body);
            r.u32()?;
            let n = r.count(4)?;
            Some((0..n).map(|_| r.u32()).collect::<Result<_>>()?)
        }
        None => None,
    };

    let mut out = Vec::with_capacity(sizes.len());
    let mut next = 0usize;
    for (index, &start) in chunks.iter().enumerate() {
        let number = index as u32 + 1;
        let Some(&(_, in_chunk)) = runs.iter().rev().find(|(first, _)| *first <= number) else {
            bail!("a track whose chunks are not all accounted for");
        };
        let mut offset = start;
        for _ in 0..in_chunk {
            let Some(&size) = sizes.get(next) else {
                break;
            };
            out.push(Sample {
                offset,
                size,
                duration: durations[next],
                sync: sync.as_ref().is_none_or(|s| s.binary_search(&(next as u32 + 1)).is_ok()),
            });
            offset = offset.checked_add(size as u64).context("a sample past the end of any file")?;
            next += 1;
        }
    }
    if out.len() != sizes.len() {
        bail!("a track whose chunks hold fewer samples than it says it has");
    }
    Ok(out)
}

/// HEVC's parameter sets and NAL length size from an `hvcC` box.
fn hvcc(data: &[u8], hvcc: &Atom) -> Result<(usize, Vec<u8>, Vec<u8>, Vec<u8>)> {
    let mut r = Reader::new(data, &hvcc.body);
    r.take(21)?;
    let length_size = (r.u8()? & 3) as usize + 1;
    let arrays = r.u8()?;
    let (mut vps, mut sps, mut pps) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..arrays {
        let kind = r.u8()? & 0x3f;
        for _ in 0..r.u16()? {
            let len = r.u16()? as usize;
            let unit = r.take(len)?;
            let into = match kind {
                32 => &mut vps,
                33 => &mut sps,
                34 => &mut pps,
                _ => continue,
            };
            if into.is_empty() {
                *into = unit.to_vec();
            }
        }
    }
    if vps.is_empty() || sps.is_empty() || pps.is_empty() {
        bail!("an HEVC track without its parameter sets");
    }
    Ok((length_size, vps, sps, pps))
}

/// A descriptor's tag and body (MPEG-4's own framing, a length of up to four bytes).
fn descriptor<'a>(r: &mut Reader<'a>) -> Result<(u8, &'a [u8])> {
    let tag = r.u8()?;
    let mut len = 0usize;
    for _ in 0..4 {
        let byte = r.u8()?;
        len = len << 7 | (byte & 0x7f) as usize;
        if byte & 0x80 == 0 {
            break;
        }
    }
    Ok((tag, r.take(len)?))
}

/// AAC's AudioSpecificConfig and bit rate from an `esds` box.
fn esds(data: &[u8], esds: &Atom) -> Result<(Vec<u8>, u32)> {
    let mut r = Reader::new(data, &esds.body);
    r.u32()?;
    let (tag, es) = descriptor(&mut r)?;
    if tag != 0x03 {
        bail!("an audio track whose description is not one");
    }
    let mut r = Reader { data: es, at: 0 };
    r.take(3)?;
    let (tag, config) = descriptor(&mut r)?;
    if tag != 0x04 {
        bail!("an audio track with no decoder description");
    }
    let mut r = Reader { data: config, at: 0 };
    if r.u8()? != 0x40 {
        bail!("an audio track that is not AAC");
    }
    r.take(8)?;
    let bitrate = r.u32()?;
    let (tag, specific) = descriptor(&mut r)?;
    if tag != 0x05 || specific.len() < 2 || specific.len() > 64 {
        bail!("an AAC track with no configuration");
    }
    Ok((specific.to_vec(), bitrate))
}

fn track(data: &[u8], trak: &Atom, movie: &mut Movie) -> Result<()> {
    let Some(mdia) = child(data, trak, b"mdia") else {
        return Ok(());
    };
    let handler = child(data, &mdia, b"hdlr").and_then(|h| data.get(h.body.start + 8..h.body.start + 12).map(<[u8]>::to_vec));
    let mdhd = child(data, &mdia, b"mdhd").context("a track with no time base")?;
    let mut r = Reader::new(data, &mdhd.body);
    let version = r.u8()?;
    r.take(if version == 1 { 3 + 16 } else { 3 + 8 })?;
    let timescale = r.u32()?;
    if timescale == 0 {
        bail!("a track with no time base");
    }
    let Some(stbl) = descend(data, &mdia, &[b"minf", b"stbl"]) else {
        return Ok(());
    };
    let stsd = child(data, &stbl, b"stsd").context("a track that does not say what it holds")?;
    let entry = atoms(data, stsd.body.start + 8..stsd.body.end).into_iter().next().context("a track that does not say what it holds")?;
    match handler.as_deref() {
        Some(b"vide") if movie.video.is_none() => {
            let mut r = Reader::new(data, &entry.body);
            r.take(24)?;
            let (width, height) = (r.u16()? as u32, r.u16()? as u32);
            let inner = Atom { kind: entry.kind, body: (entry.body.start + 78).min(entry.body.end)..entry.body.end };
            let (kind, length_size) = match &entry.kind {
                b"hvc1" | b"hev1" => {
                    let (length_size, vps, sps, pps) = hvcc(data, &child(data, &inner, b"hvcC").context("an HEVC track with no configuration")?)?;
                    (VideoKind::Hevc { vps, sps, pps }, length_size)
                }
                b"avc1" | b"avc3" => (VideoKind::Avc, 4),
                other => (VideoKind::Other(String::from_utf8_lossy(other).into_owned()), 4),
            };
            movie.video = Some(VideoTrack { kind, width, height, timescale, length_size, samples: samples(data, &stbl)? });
        }
        Some(b"soun") if movie.audio.is_none() && &entry.kind == b"mp4a" => {
            let mut r = Reader::new(data, &entry.body);
            r.take(16)?;
            let channels = r.u16()?;
            r.take(6)?;
            let sample_rate = r.u32()? >> 16;
            let inner = Atom { kind: entry.kind, body: (entry.body.start + 28).min(entry.body.end)..entry.body.end };
            // A sound track that is not plain AAC is left out: the clip plays without it.
            if let Some(Ok((specific_config, bitrate))) = child(data, &inner, b"esds").map(|e| esds(data, &e)) {
                movie.audio = Some(AudioTrack { sample_rate, channels, specific_config, bitrate, timescale, samples: samples(data, &stbl)? });
            }
        }
        _ => {}
    }
    Ok(())
}

/// Reads the tracks of a file of `size` bytes, any part of which `read_at(offset, length)`
/// gives.
pub fn read(size: u64, read_at: &mut dyn FnMut(u64, usize) -> Result<Vec<u8>>) -> Result<Movie> {
    // The boxes at the top of the file, by their headers alone, until the index is found.
    let mut at = 0u64;
    let moov = loop {
        if at + 8 > size {
            bail!("the file has no index (it may be a kind of MP4 that is made of fragments)");
        }
        let header = read_at(at, 16.min((size - at) as usize))?;
        if header.len() < 8 {
            bail!("the file ends in the middle of a box");
        }
        let short = u32::from_be_bytes(header[0..4].try_into().expect("four bytes")) as u64;
        let (start, length) = match short {
            1 if header.len() >= 16 => (16u64, u64::from_be_bytes(header[8..16].try_into().expect("eight bytes"))),
            0 => (8, size - at),
            n => (8, n),
        };
        if length < start || at.checked_add(length).is_none_or(|end| end > size) {
            bail!("the file's boxes do not add up to the file");
        }
        if &header[4..8] == b"moov" {
            if length > LARGEST_INDEX {
                bail!("the file's index is too large to read");
            }
            break read_at(at + start, (length - start) as usize)?;
        }
        at += length;
    };
    let whole = Atom { kind: *b"moov", body: 0..moov.len() };
    let mut movie = Movie::default();
    for trak in atoms(&moov, whole.body.clone()).iter().filter(|a| &a.kind == b"trak") {
        track(&moov, trak, &mut movie)?;
    }
    for samples in movie.video.iter().map(|v| &v.samples).chain(movie.audio.iter().map(|a| &a.samples)) {
        if samples.iter().any(|s| s.offset.checked_add(s.size as u64).is_none_or(|end| end > size)) {
            bail!("the file says it has samples past its own end");
        }
    }
    Ok(movie)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4::{AudioConfig, AvcEntry, HevcEntry, Mp4Writer};
    use aw_proto::hevc::testing::{PPS_720, SPS_720, VPS_720};

    fn read_file(path: &std::path::Path) -> Result<Movie> {
        let data = std::fs::read(path).unwrap();
        read(data.len() as u64, &mut |at, len| Ok(data[at as usize..at as usize + len].to_vec()))
    }

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("aw-demux-{}-{name}.mp4", std::process::id()))
    }

    #[test]
    fn a_file_the_app_wrote_reads_back_as_it_was_written() {
        let path = temp("hevc");
        let mut w = Mp4Writer::create(&path).unwrap();
        let video = w.add_video(90_000);
        let audio = w.add_audio(AudioConfig { name: "Mix".into(), sample_rate: 48_000, channels: 2, specific_config: vec![0x11, 0x90], bitrate: 160_000 });
        let about = aw_proto::hevc::Sps::parse(SPS_720).unwrap();
        let entry = w.video_entry(video, HevcEntry { vps: VPS_720.to_vec(), sps: SPS_720.to_vec(), pps: PPS_720.to_vec(), about }).unwrap();
        let mut wrote = Vec::new();
        for n in 0..30u32 {
            let picture = vec![n as u8; 100 + n as usize];
            w.write_sample(video, &picture, 1500, n % 10 == 0, entry).unwrap();
            wrote.push(picture);
            w.write_sample(audio, &[0xa0 + n as u8; 20], 1024, true, 1).unwrap();
        }
        w.finish(500).unwrap();
        let movie = read_file(&path).unwrap();
        let v = movie.video.as_ref().unwrap();
        assert_eq!(v.kind, VideoKind::Hevc { vps: VPS_720.to_vec(), sps: SPS_720.to_vec(), pps: PPS_720.to_vec() });
        assert_eq!((v.width, v.height, v.timescale, v.length_size, v.samples.len()), (1280, 720, 90_000, 4, 30));
        assert_eq!(v.duration_ms(), 500);
        let data = std::fs::read(&path).unwrap();
        for (n, s) in v.samples.iter().enumerate() {
            assert_eq!(&data[s.offset as usize..s.offset as usize + s.size as usize], &wrote[n][..], "picture {n}");
            assert_eq!((s.duration, s.sync), (1500, n % 10 == 0));
        }
        let a = movie.audio.as_ref().unwrap();
        assert_eq!((a.sample_rate, a.channels, a.specific_config.as_slice(), a.bitrate, a.samples.len()), (48_000, 2, &[0x11u8, 0x90][..], 160_000, 30));
        assert_eq!(data[a.samples[3].offset as usize], 0xa3);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_h264_file_is_named_as_one() {
        let path = temp("avc");
        let mut w = Mp4Writer::create(&path).unwrap();
        let video = w.add_video(90_000);
        let sps = aw_proto::h264::testing::sps(100, 1280, 720);
        let entry = w.video_entry(video, AvcEntry { sps, pps: vec![0x68, 0xce, 0x3c, 0x80], width: 1280, height: 720 }).unwrap();
        w.write_sample(video, &[1, 2, 3], 1500, true, entry).unwrap();
        w.finish(17).unwrap();
        let movie = read_file(&path).unwrap();
        assert_eq!(movie.video.unwrap().kind, VideoKind::Avc);
        assert!(movie.audio.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_damaged_file_is_refused_without_panicking() {
        let path = temp("bent");
        let mut w = Mp4Writer::create(&path).unwrap();
        let video = w.add_video(90_000);
        let about = aw_proto::hevc::Sps::parse(SPS_720).unwrap();
        let entry = w.video_entry(video, HevcEntry { vps: VPS_720.to_vec(), sps: SPS_720.to_vec(), pps: PPS_720.to_vec(), about }).unwrap();
        for n in 0..8u8 {
            w.write_sample(video, &[n; 40], 1500, n == 0, entry).unwrap();
        }
        w.finish(133).unwrap();
        let good = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let try_read = |data: &[u8]| read(data.len() as u64, &mut |at, len| data.get(at as usize..at as usize + len).map(<[u8]>::to_vec).context("past the end"));
        assert!(try_read(&good).is_ok());
        // Cut short anywhere, and with any byte of its index changed: an answer either way, never a panic.
        for end in (0..good.len()).step_by(7) {
            let _ = try_read(&good[..end]);
        }
        let index = good.windows(4).position(|w| w == b"moov").unwrap();
        for at in index..good.len() {
            let mut bent = good.clone();
            bent[at] ^= 0xff;
            if let Ok(movie) = try_read(&bent) {
                for s in movie.video.iter().flat_map(|v| &v.samples) {
                    assert!(s.offset + s.size as u64 <= bent.len() as u64);
                }
            }
        }
    }
}
