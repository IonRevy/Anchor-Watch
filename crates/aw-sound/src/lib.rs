//! Sound board bites: short sounds a user makes once and plays to their friends.
//!
//! Each bite is one Ogg Opus file (RFC 7845) named `<id>.opus` in the app's data folder.
//! The file carries everything about the bite in its tags, so there is no separate
//! database: the name (`TITLE`), the ID and age that friends mute it by, the emoji
//! icon and the volume. The volume is applied when the bite plays, not baked into the
//! samples, so 200% does not clip the file.
//!
//! Friends' apps play the files with Web Audio, which decodes Ogg Opus by itself. They
//! read the same tags, so [`read`] is strict: the bytes come from other people's PCs.

mod ogg;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use opus::{Application, Bitrate, Channels, Encoder};
use serde::{Deserialize, Serialize};

use ogg::{CONTINUED, FIRST, LAST, Page, Writer};

/// The longest bite.
pub const MAX_DURATION_MS: u32 = 15_000;
/// The biggest bite file. 15 s at 96 kbit/s is about 180 KB.
pub const MAX_BYTES: usize = 512 * 1024;
/// The loudest volume, 200%.
pub const MAX_GAIN: f32 = 2.0;
/// A name holds this many characters after trimming.
pub const MAX_NAME_CHARS: usize = 40;
/// An icon holds this many bytes of text: one emoji, even one joined from several, or
/// a few letters.
pub const MAX_ICON_BYTES: usize = 32;
/// The most a bite's picture (a small WebP, kept in its tags as cover art is) may take.
pub const MAX_PICTURE_BYTES: usize = 48 * 1024;

const RATE: u32 = 48_000;
/// Samples per channel in one 20 ms frame.
const FRAME: usize = 960;
const BITRATE: i32 = 96_000;
/// The most bytes libopus suggests a packet can need.
const MAX_PACKET: usize = 4000;
const MAX_SAMPLES: u64 = MAX_DURATION_MS as u64 * RATE as u64 / 1000;

const NOT_A_BITE: &str = "this is not a sound board bite";

/// What a bite is called and how it plays.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundMeta {
    /// Like `Chris_000`; see [`is_valid_id`].
    pub id: String,
    /// 0–99, drawn by [`new_age`] when the bite is made. A new bite on an old ID gets a
    /// new age, so friends who muted the old one hear the new one.
    pub age: u8,
    pub name: String,
    /// An emoji or a few letters; may be empty.
    pub icon: String,
    /// Volume at playback, 0.0–2.0 (0–200%). Stored with two decimals.
    pub gain: f32,
    /// The icon as a picture: a small WebP kept in the file as its cover art, so it
    /// travels with the sound. Not part of the card friends are shown.
    #[serde(skip)]
    pub picture: Option<Vec<u8>>,
}

/// A bite as read back from its file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundInfo {
    pub meta: SoundMeta,
    pub duration_ms: u32,
}

impl SoundMeta {
    /// Checks the rules every bite follows. [`encode`], [`retag`] and [`read`] all apply
    /// them, so the page can call this first to show the problem early.
    pub fn check(&self) -> Result<()> {
        if !is_valid_id(&self.id) {
            bail!("the sound's ID is not like Chris_000");
        }
        if self.age > 99 {
            bail!("the sound's age is not between 00 and 99");
        }
        let name = self.name.trim();
        let chars = name.chars().count();
        if chars == 0 {
            bail!("the sound needs a name");
        }
        if chars > MAX_NAME_CHARS {
            bail!("the sound's name is longer than {MAX_NAME_CHARS} characters");
        }
        if name.chars().any(is_text_control) {
            bail!("the sound's name has a line break or other control character in it");
        }
        if self.icon.len() > MAX_ICON_BYTES {
            bail!("the sound's icon is too long: one emoji or a few letters fit");
        }
        if self.icon.chars().any(is_text_control) {
            bail!("the sound's icon has a line break or other control character in it");
        }
        if !(0.0..=MAX_GAIN).contains(&self.gain) {
            bail!("the sound's volume is not between 0% and 200%");
        }
        if let Some(picture) = &self.picture {
            if picture.len() > MAX_PICTURE_BYTES {
                bail!("the sound's picture is bigger than 48 KB");
            }
            if !is_webp(picture) {
                bail!("the sound's picture is not a WebP picture");
            }
        }
        Ok(())
    }
}

/// A character that steers how text is shown rather than being part of it: a line break
/// or other control character, or one of the marks that flip the direction text reads
/// in. A friend could use those to make a bite's name show backwards or run over the
/// text next to it. Emoji joiners and variation selectors are not among them, so a flag
/// or a joined emoji still passes.
pub fn is_text_control(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Whether bytes start as a WebP file does.
pub fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

/// Encodes interleaved stereo 48 kHz samples as an Ogg Opus bite with `meta` in its tags.
pub fn encode(pcm: &[f32], meta: &SoundMeta) -> Result<Vec<u8>> {
    meta.check()?;
    if pcm.is_empty() {
        bail!("the sound is empty");
    }
    if !pcm.len().is_multiple_of(2) {
        bail!("the sound is not stereo: its samples do not pair up");
    }
    if (pcm.len() / 2) as u64 > MAX_SAMPLES {
        bail!("the sound is longer than 15 seconds");
    }
    let bytes = write_stream(pcm, meta)?;
    if bytes.len() > MAX_BYTES {
        bail!("the sound came out bigger than 512 KB");
    }
    Ok(bytes)
}

/// Encodes without the length checks, so tests can make files that break them.
fn write_stream(pcm: &[f32], meta: &SoundMeta) -> Result<Vec<u8>> {
    let mut encoder = Encoder::new(RATE, Channels::Stereo, Application::Audio)
        .context("could not create an Opus encoder")?;
    encoder.set_bitrate(Bitrate::Bits(BITRATE))?;
    // The decoder's output runs this many samples behind its input. OpusHead tells
    // players to drop them, and the input gets as many zeros at the end so its last
    // samples still come out.
    let pre_skip = u16::try_from(encoder.get_lookahead()?)
        .context("the Opus encoder reported an odd delay")?;
    let samples = pcm.len() / 2;
    let frames = (samples + usize::from(pre_skip)).div_ceil(FRAME);
    let mut input: Vec<f32> = pcm
        .iter()
        .map(|&s| if s.is_finite() { s } else { 0.0 })
        .collect();
    input.resize(frames * FRAME * 2, 0.0);

    let mut out = vec![0u8; MAX_PACKET];
    let mut packets = Vec::with_capacity(frames);
    for frame in input.as_chunks::<{ FRAME * 2 }>().0 {
        let len = encoder
            .encode_float(frame, &mut out)
            .context("the Opus encoder failed")?;
        packets.push(out[..len].to_vec());
    }

    let mut ogg = Writer::new(random_u32());
    ogg.header(FIRST, &opus_head(pre_skip));
    ogg.header(0, &opus_tags(meta));
    // The last granule counts the pre-skip and the real samples, not the padding, so
    // the decoded length comes out exact.
    ogg.audio(&packets, FRAME as u64, u64::from(pre_skip) + samples as u64);
    Ok(ogg.out)
}

/// The identification header: version 1, stereo, no output gain, mapping family 0.
fn opus_head(pre_skip: u16) -> Vec<u8> {
    let mut head = Vec::with_capacity(19);
    head.extend_from_slice(b"OpusHead");
    head.push(1);
    head.push(2);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&RATE.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes());
    head.push(0);
    head
}

/// The comment header with the bite's details.
fn opus_tags(meta: &SoundMeta) -> Vec<u8> {
    // Two decimals, and never "-0.00".
    let gain = if meta.gain == 0.0 { 0.0 } else { meta.gain };
    let mut comments = vec![
        format!("TITLE={}", meta.name.trim()),
        format!("ANCHOR_ID={}", meta.id),
        format!("ANCHOR_AGE={:02}", meta.age),
        format!("ANCHOR_ICON={}", meta.icon),
        format!("ANCHOR_GAIN={gain:.2}"),
        "ENCODER=Anchor Watch".to_string(),
    ];
    if let Some(picture) = &meta.picture {
        comments.push(format!("{PICTURE_KEY}={}", base64(&picture_block(picture))));
    }
    tags_packet(opus::version(), &comments)
}

/// The tag cover art goes in (the Ogg convention): a FLAC picture block in base64.
const PICTURE_KEY: &str = "METADATA_BLOCK_PICTURE";
const PICTURE_MIME: &str = "image/webp";
/// "Cover (front)" among the picture types.
const PICTURE_FRONT_COVER: u32 = 3;

/// A FLAC picture block holding a WebP picture as the front cover. Its sizes are left
/// at 0 (unknown), which players accept.
fn picture_block(picture: &[u8]) -> Vec<u8> {
    let mut block = Vec::with_capacity(picture.len() + 48);
    block.extend_from_slice(&PICTURE_FRONT_COVER.to_be_bytes());
    block.extend_from_slice(&(PICTURE_MIME.len() as u32).to_be_bytes());
    block.extend_from_slice(PICTURE_MIME.as_bytes());
    // No description; width, height, color depth and color count unknown.
    block.extend_from_slice(&[0; 20]);
    block.extend_from_slice(&(picture.len() as u32).to_be_bytes());
    block.extend_from_slice(picture);
    block
}

/// The WebP picture in a FLAC picture block, if that is what it holds.
fn picture_from_block(block: &[u8]) -> Option<Vec<u8>> {
    let mut rest = block;
    let be = |rest: &mut &[u8]| take(rest, 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    be(&mut rest)?;
    let mime = be(&mut rest)? as usize;
    if take(&mut rest, mime)? != PICTURE_MIME.as_bytes() {
        return None;
    }
    let description = be(&mut rest)? as usize;
    take(&mut rest, description)?;
    take(&mut rest, 16)?;
    let len = be(&mut rest)? as usize;
    let picture = take(&mut rest, len)?;
    (len <= MAX_PICTURE_BYTES && is_webp(picture)).then(|| picture.to_vec())
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = u32::from(chunk[0]) << 16
            | u32::from(*chunk.get(1).unwrap_or(&0)) << 8
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(BASE64[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut count) = (0u32, 0u32);
    for c in text.bytes() {
        let value = BASE64.iter().position(|&b| b == c)? as u32;
        bits = bits << 6 | value;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

fn tags_packet(vendor: &str, comments: &[String]) -> Vec<u8> {
    let mut tags = Vec::new();
    tags.extend_from_slice(b"OpusTags");
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor.as_bytes());
    tags.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for comment in comments {
        tags.extend_from_slice(&(comment.len() as u32).to_le_bytes());
        tags.extend_from_slice(comment.as_bytes());
    }
    tags
}

/// Reads a bite's details and length from its file, refusing anything that is not a
/// well-formed bite within the limits.
pub fn read(bytes: &[u8]) -> Result<SoundInfo> {
    Ok(parse(bytes)?.info)
}

/// Gives a bite new tags (a new name, icon or volume) without encoding it again: the
/// sound pages are copied as they are, then numbered and checksummed afresh.
pub fn retag(bytes: &[u8], meta: &SoundMeta) -> Result<Vec<u8>> {
    meta.check()?;
    let stream = parse(bytes)?;
    Ok(rebuild(&stream, &opus_tags(meta)))
}

fn rebuild(stream: &Stream<'_>, tags: &[u8]) -> Vec<u8> {
    let mut ogg = Writer::new(stream.serial);
    let head = &stream.pages[0];
    ogg.page(head.flags, head.granule, head.lacing, head.data);
    ogg.header(0, tags);
    for page in &stream.pages[stream.audio_from..] {
        ogg.page(page.flags, page.granule, page.lacing, page.data);
    }
    ogg.out
}

/// A bite file taken apart and checked.
struct Stream<'a> {
    serial: u32,
    pages: Vec<Page<'a>>,
    /// The first page with sound on it.
    audio_from: usize,
    #[cfg(test)]
    pre_skip: u16,
    /// The sound packets in order.
    #[cfg(test)]
    audio: Vec<Vec<u8>>,
    info: SoundInfo,
}

fn parse(bytes: &[u8]) -> Result<Stream<'_>> {
    if bytes.len() > MAX_BYTES {
        bail!("the sound file is bigger than 512 KB");
    }
    if !bytes.starts_with(b"OggS") {
        bail!("{NOT_A_BITE}: it is not an Ogg file");
    }
    let pages = ogg::pages(bytes)?;
    let Some(first) = pages.first() else {
        bail!("{NOT_A_BITE}: it is not an Ogg file");
    };
    let serial = first.serial;
    let last = pages.len() - 1;
    for (i, page) in pages.iter().enumerate() {
        if page.serial != serial || (i > 0 && page.has(FIRST)) {
            bail!("the sound file holds more than one stream");
        }
        if page.sequence as usize != i {
            bail!("the sound file is damaged: pages are missing or out of order");
        }
        if page.has(LAST) && i != last {
            bail!("the sound file has more data after its end");
        }
    }
    if !first.has(FIRST) {
        bail!("the sound file is damaged: it does not start at the beginning of a stream");
    }
    if !pages[last].has(LAST) {
        bail!("the sound file is cut short");
    }

    let packets = ogg::packets(&pages)?;
    let goes_on = |i: usize| pages.get(i + 1).is_some_and(|p| p.has(CONTINUED));
    // RFC 7845: OpusHead alone on the first page, then OpusTags on pages of its own.
    if packets.ends[0] != 1 || goes_on(0) {
        bail!("{NOT_A_BITE}: it is not Opus audio");
    }
    let pre_skip = parse_head(&packets.data[0])?;
    let Some(tags_end) = packets.ends.iter().position(|&n| n >= 2) else {
        bail!("the sound file is cut short");
    };
    if packets.ends[tags_end] != 2 || goes_on(tags_end) {
        bail!("the sound file is damaged: its tags share a page with the sound");
    }
    if pages[..=tags_end].iter().any(|p| p.granule != 0) {
        bail!("the sound file is damaged: its header pages have a position");
    }
    let meta = parse_tags(&packets.data[1])?;

    // Each sound page's granule counts the samples of every packet ended so far. Only
    // the last may count fewer, to trim the padding in the last packet and no more, so
    // the length read here is the length a player plays.
    let audio_from = tags_end + 1;
    if audio_from > last {
        bail!("the sound file has no sound in it");
    }
    let mut total = 0u64;
    for (i, page) in pages.iter().enumerate().skip(audio_from) {
        let ended = &packets.data[packets.ends[i - 1]..packets.ends[i]];
        let mut last_packet = 0;
        for packet in ended {
            last_packet = packet_samples(packet)?;
            total += last_packet;
        }
        let fits = if i == last {
            !ended.is_empty() && page.granule <= total && page.granule > total - last_packet
        } else if ended.is_empty() {
            page.granule == u64::MAX
        } else {
            page.granule == total
        };
        if !fits {
            bail!("the sound file is damaged: its length does not match its sound");
        }
    }
    let end = pages[last].granule;
    if end <= u64::from(pre_skip) {
        bail!("the sound file has no sound in it");
    }
    let samples = end - u64::from(pre_skip);
    if samples > MAX_SAMPLES {
        bail!("the sound is longer than 15 seconds");
    }
    let duration_ms = (samples * 1000).div_ceil(u64::from(RATE)) as u32;

    Ok(Stream {
        serial,
        pages,
        audio_from,
        #[cfg(test)]
        pre_skip,
        #[cfg(test)]
        audio: packets.data.into_iter().skip(2).collect(),
        info: SoundInfo { meta, duration_ms },
    })
}

/// Checks OpusHead and returns its pre-skip.
fn parse_head(head: &[u8]) -> Result<u16> {
    if head.len() < 19 || !head.starts_with(b"OpusHead") {
        bail!("{NOT_A_BITE}: it is not Opus audio");
    }
    if head[8] & 0xF0 != 0 {
        bail!("the sound file uses an Opus version this app does not know");
    }
    let channels = head[9];
    let pre_skip = u16::from_le_bytes([head[10], head[11]]);
    let output_gain = i16::from_le_bytes([head[16], head[17]]);
    let family = head[18];
    if family != 0 || !(1..=2).contains(&channels) {
        bail!("the sound is not mono or stereo");
    }
    // Players apply this gain on their own, up to +128 dB, past the volume limit.
    if output_gain != 0 {
        bail!("the sound file sets its own loudness, which bites may not do");
    }
    Ok(pre_skip)
}

/// Reads the bite's details from OpusTags. Field names are matched without regard to
/// case, as Vorbis comments are; other fields are left alone.
fn parse_tags(tags: &[u8]) -> Result<SoundMeta> {
    const KEYS: [&str; 6] = [
        "TITLE",
        "ANCHOR_ID",
        "ANCHOR_AGE",
        "ANCHOR_ICON",
        "ANCHOR_GAIN",
        PICTURE_KEY,
    ];
    let cut = || anyhow!("the sound file is damaged: its tags are cut short");
    let mut rest = tags
        .strip_prefix(b"OpusTags")
        .ok_or_else(|| anyhow!("{NOT_A_BITE}: it has no Opus tags"))?;
    let vendor = take_u32(&mut rest).ok_or_else(cut)?;
    take(&mut rest, vendor as usize).ok_or_else(cut)?;
    let count = take_u32(&mut rest).ok_or_else(cut)?;
    let mut values: [Option<&str>; 6] = [None; 6];
    for _ in 0..count {
        let len = take_u32(&mut rest).ok_or_else(cut)?;
        let comment = take(&mut rest, len as usize).ok_or_else(cut)?;
        let Some(eq) = comment.iter().position(|&b| b == b'=') else {
            continue;
        };
        let (key, value) = (&comment[..eq], &comment[eq + 1..]);
        let Some(slot) = KEYS
            .iter()
            .position(|k| k.as_bytes().eq_ignore_ascii_case(key))
        else {
            continue;
        };
        let key = KEYS[slot];
        let value = std::str::from_utf8(value)
            .map_err(|_| anyhow!("the sound file's {key} tag is not valid text"))?;
        if values[slot].replace(value).is_some() {
            bail!("the sound file has two {key} tags");
        }
    }
    let [
        Some(name),
        Some(id),
        Some(age),
        Some(icon),
        Some(gain),
        picture,
    ] = values
    else {
        let missing = KEYS[values.iter().position(Option::is_none).unwrap_or(0)];
        bail!("{NOT_A_BITE}: it has no {missing} tag");
    };
    if age.len() != 2 || !age.bytes().all(|b| b.is_ascii_digit()) {
        bail!("the sound's age is not two digits");
    }
    let meta = SoundMeta {
        id: id.to_string(),
        age: age.parse()?,
        name: name.trim().to_string(),
        icon: icon.to_string(),
        gain: gain
            .parse()
            .map_err(|_| anyhow!("the sound's volume is not a number"))?,
        // A picture that is not one of ours (another tool's cover art) is left out.
        picture: picture
            .and_then(from_base64)
            .and_then(|block| picture_from_block(&block)),
    };
    meta.check()?;
    Ok(meta)
}

fn take<'a>(rest: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if n > rest.len() {
        return None;
    }
    let (taken, left) = rest.split_at(n);
    *rest = left;
    Some(taken)
}

fn take_u32(rest: &mut &[u8]) -> Option<u32> {
    let bytes = take(rest, 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Samples at 48 kHz one Opus packet decodes to, from its first bytes.
fn packet_samples(packet: &[u8]) -> Result<u64> {
    if packet.is_empty() {
        bail!("the sound file is damaged: a piece of the sound is empty");
    }
    let samples = opus::packet::get_nb_samples(packet, RATE)
        .map_err(|_| anyhow!("the sound file is damaged: a piece of the sound is not Opus"))?;
    Ok(samples as u64)
}

/// The part of an ID before the number: the display name's ASCII letters and digits, at
/// most 20 of them, or "User" when none are left.
pub fn id_prefix(user_name: &str) -> String {
    let prefix: String = user_name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(20)
        .collect();
    if prefix.is_empty() {
        "User".to_string()
    } else {
        prefix
    }
}

/// The lowest free ID for a user, `Prefix_000` to `Prefix_999`. IDs are compared without
/// regard to case, because they are file names and Windows ignores case.
pub fn next_id(user_name: &str, taken: &[&str]) -> Result<String> {
    let prefix = id_prefix(user_name);
    (0..1000)
        .map(|n| format!("{prefix}_{n:03}"))
        .find(|id| !taken.iter().any(|t| t.eq_ignore_ascii_case(id)))
        .ok_or_else(|| anyhow!("all 1000 sound buttons are in use; delete one to make another"))
}

/// Whether `id` looks like `UserName_000`: 1–20 ASCII letters and digits, an underscore
/// and exactly three digits.
pub fn is_valid_id(id: &str) -> bool {
    let Some((prefix, number)) = id.split_once('_') else {
        return false;
    };
    (1..=20).contains(&prefix.len())
        && prefix.bytes().all(|b| b.is_ascii_alphanumeric())
        && number.len() == 3
        && number.bytes().all(|b| b.is_ascii_digit())
}

/// A random age, 00–99, for a new bite. It avoids the ages the ID has had before, so
/// friends see a new button rather than one they muted, unless all 100 have been used.
pub fn new_age(previous: &[u8]) -> u8 {
    let free: Vec<u8> = (0..100).filter(|a| !previous.contains(a)).collect();
    let pool: Vec<u8> = if free.is_empty() {
        (0..100).collect()
    } else {
        free
    };
    pool[random_u32() as usize % pool.len()]
}

/// A random number from the OS. If that ever fails, the clock still gives a number that
/// differs from one call to the next.
fn random_u32() -> u32 {
    let mut bytes = [0u8; 4];
    if getrandom::fill(&mut bytes).is_ok() {
        return u32::from_le_bytes(bytes);
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    nanos.wrapping_mul(0x9E37_79B9)
}

/// Where the bite with this ID lives in the folder.
pub fn path_for(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.opus"))
}

/// The bites in a folder, sorted by ID. Files that cannot be read, are not bites, or are
/// not named after the ID inside them are skipped, so each ID appears once.
pub fn list(dir: &Path) -> Vec<(PathBuf, SoundInfo)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut sounds: Vec<(PathBuf, SoundInfo)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let stem = path.file_stem()?.to_str()?;
            let is_opus = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("opus"));
            let file = entry.metadata().ok()?;
            if !is_opus || !file.is_file() || file.len() > MAX_BYTES as u64 {
                return None;
            }
            let info = read(&std::fs::read(&path).ok()?).ok()?;
            let named_right = stem.eq_ignore_ascii_case(&info.meta.id);
            named_right.then_some((path, info))
        })
        .collect();
    sounds.sort_by(|a, b| a.1.meta.id.cmp(&b.1.meta.id));
    sounds
}

#[cfg(test)]
mod tests;
