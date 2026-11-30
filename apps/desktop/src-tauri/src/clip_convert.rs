//! HEVC clips in a chat: made into something the page can play, and given a thumbnail.
//!
//! The page plays a video a message carries with the web view's own player, which
//! decodes no HEVC. So a clip that is HEVC is converted here on the graphics card, as it
//! is watched: its pictures are decoded by a plugin's decoder program (role
//! `video.hevc-decoder`), encoded again as H.264 by whatever encoder a share would use,
//! and sent to the page a second or so at a time as pieces of a fragmented MP4
//! (`aw_clip::fmp4`), with its sound copied as it is. Only the parts of the clip that
//! are needed are fetched, so it starts playing with its first piece, and a jump is
//! answered from where it lands.
//!
//! The one who sends an HEVC clip gets its thumbnail the same way: the page cannot draw
//! one, so the first picture is decoded here and made into a JPEG.
//!
//! Without such a plugin on, an HEVC clip can only be saved, and the page says so.

use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use aw_capture::gpu::{Gpu, GpuPriority};
use aw_clip::demux::{self, Movie, VideoKind, VideoTrack};
use aw_clip::fmp4::{self, AudioHead, Piece, VideoHead};
use aw_encode::h264::{EncoderConfig, EncoderDevice, EncoderEvent, H264Profile, RateControl, Tuning};
use aw_encode::program_decoder::ProgramDecoder;
use aw_proto::{h264, hevc};
use aw_social::chat;
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Manager};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};

use crate::social::Social;

/// A thumbnail's longer side, at most.
const THUMB_SIDE: u32 = 480;
/// Pictures of the encoder's own to copy decoded ones into: an encoder may still be
/// reading one after it was handed over, so each is left alone for this many more.
const RING: usize = 8;

const NO_DECODER: &str = "This clip is HEVC, which needs a plugin that decodes it (the NVENC plugin does, on an NVIDIA card). Without one it can only be saved.";

fn movie_of(file: &mut std::fs::File) -> Result<Movie> {
    let size = file.metadata()?.len();
    demux::read(size, &mut |at, len| {
        let mut bytes = vec![0u8; len];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut bytes)?;
        Ok(bytes)
    })
}

/// A sample as its track keeps it (each NAL unit after its length) as Annex B, with the
/// track's parameter sets before it when decoding starts there.
fn annex_b(sample: &[u8], track: &VideoTrack, sync: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(sample.len() + 256);
    if sync && let VideoKind::Hevc { vps, sps, pps } = &track.kind {
        for set in [vps, sps, pps] {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(set);
        }
    }
    let mut at = 0;
    while at + track.length_size <= sample.len() {
        let len = sample[at..at + track.length_size].iter().fold(0usize, |n, b| n << 8 | *b as usize);
        at += track.length_size;
        let Some(unit) = sample.get(at..at + len) else {
            break;
        };
        // The parameter sets are there already: a file may carry them among its samples too.
        if !(sync && matches!(hevc::nal_type(unit), hevc::NAL_VPS | hevc::NAL_SPS | hevc::NAL_PPS)) {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(unit);
        }
        at += len;
    }
    out
}

/// What decodes a clip's pictures: the card, and the plugin's program on it.
struct Decoding {
    decoder: ProgramDecoder,
    size: (u32, u32),
    gpu: Gpu,
}

fn decoding(track: &VideoTrack) -> Result<Decoding> {
    let VideoKind::Hevc { sps, .. } = &track.kind else {
        bail!("This clip is not HEVC.");
    };
    let about = hevc::Sps::parse(sps)?;
    let size = (about.width & !1, about.height & !1);
    // Ahead of a game that has the card: at the usual priority a clip converts slower
    // than it plays while one runs (measured: 67 ms a picture to encode, 25 to decode).
    let gpu = Gpu::new(GpuPriority::Realtime)?;
    let decoder = decoder_on(&EncoderDevice { device: &gpu.device, adapter_luid: gpu.adapter_luid, adapter_name: &gpu.adapter_name }, size)?;
    Ok(Decoding { decoder, size, gpu })
}

/// A decoder handed from the thread that started it to the one that uses it.
struct Started(Result<ProgramDecoder>);

// What keeps a decoder from being sent by itself is the Windows handles of its shared
// pictures, which belong to the process, not to a thread; nothing of it stays behind on
// the thread that made it.
unsafe impl Send for Started {}

/// A plugin's HEVC decoder for pictures of `size`, on `device`.
fn decoder_on(device: &EncoderDevice, size: (u32, u32)) -> Result<ProgramDecoder> {
    let (part, mut spec) = crate::plugins::encoder_program("video.hevc-decoder").ok_or_else(|| anyhow!(NO_DECODER))?;
    spec.priority = "realtime";
    let decoder = ProgramDecoder::new(device, &spec, "hevc", size.0, size.1).inspect_err(|e| crate::plugins::part_problem(&part, &format!("It did not decode a {}×{} HEVC clip: {e:#}", size.0, size.1)))?;
    crate::plugins::part_fine(&part);
    Ok(decoder)
}

fn read_sample(file: &mut std::fs::File, at: u64, size: u32) -> Result<Vec<u8>> {
    let mut bytes = vec![0u8; size as usize];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// A stretch of a clip is converted at a time: about this much of it.
const PIECE_MS: u64 = 1000;
/// Converting runs no further ahead of where the clip is being watched than this.
const AHEAD_MS: u64 = 20_000;

/// What the page is sent over a clip's channel: the first byte of each message.
const SAYS_HEADER: u8 = 0;
const SAYS_PIECE: u8 = 1;
const SAYS_KIND: u8 = 2;
const SAYS_END: u8 = 3;
const SAYS_FAILED: u8 = 4;

/// Windows' timer at a millisecond for as long as this lives.
struct FineTimer;

impl FineTimer {
    fn new() -> Self {
        unsafe { timeBeginPeriod(1) };
        Self
    }
}

impl Drop for FineTimer {
    fn drop(&mut self) {
        unsafe { timeEndPeriod(1) };
    }
}

/// How far ahead of the converter the clip is fetched, so that it reads what is here.
const FETCH_AHEAD: u64 = 4 << 20;

/// A clip being converted for the page as it plays.
#[derive(Default)]
struct Session {
    stop: AtomicBool,
    /// Where in the file the converter is reading: the clip is fetched ahead of it.
    reading: AtomicU64,
    /// Where the viewer jumped to (ms), until the converter has gone there.
    jump: Mutex<Option<u64>>,
    /// Where the viewer is watching (ms).
    at: AtomicU64,
}

static SESSIONS: Mutex<Option<HashMap<u64, Arc<Session>>>> = Mutex::new(None);
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

fn session(id: u64) -> Option<Arc<Session>> {
    SESSIONS.lock().unwrap().as_ref().and_then(|s| s.get(&id).cloned())
}

/// What the page is told when a clip's conversion starts.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    session: u64,
    duration_ms: u64,
    width: u32,
    height: u32,
}

/// Any part of a file a message carries, read through the pieces fetched so far and
/// fetching the ones that are missing: the whole file is never waited for.
fn reader(social: Arc<Social>, room: String, hash: String, size: u64) -> impl FnMut(u64, usize) -> Result<Vec<u8>> {
    move |at, len| {
        let mut bytes = Vec::with_capacity(len);
        while bytes.len() < len {
            let part = social.watch_file(&room, &hash, size, at + bytes.len() as u64, (len - bytes.len()) as u64)?;
            if part.is_empty() {
                bail!("The clip ends before what its index says it holds.");
            }
            bytes.extend_from_slice(&part);
        }
        bytes.truncate(len);
        Ok(bytes)
    }
}

/// Starts converting the HEVC clip `hash` of a message in `room` for the page to play as
/// it comes: its index is read (from the end of the file, fetched first), and from then
/// on stretches of about a second are fetched, decoded by a plugin's decoder, encoded
/// as H.264 and sent down `out` as pieces of a fragmented MP4, staying a little ahead of
/// where the page says it is watching (`clip_stream_at`) and going wherever it jumps
/// (`clip_stream_seek`). The first byte of each message says what it is: 2 the kind of
/// video (text, for the player), 0 the header, 1 a piece, 3 the clip's end, 4 why it
/// stopped (text).
#[tauri::command]
pub async fn clip_stream_open(app: AppHandle, room: String, hash: String, size: u64, out: Channel<InvokeResponseBody>) -> Result<Opened, String> {
    let social = app.state::<Arc<Social>>().inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<Opened> {
        if !chat::is_hash(&hash) {
            bail!("That is not a file.");
        }
        let mut ahead = reader(social.clone(), room.clone(), hash.clone(), size);
        let mut read = reader(social, room, hash, size);
        let movie = demux::read(size, &mut read).context("This clip could not be read")?;
        let track = movie.video.clone().context("This clip has no pictures.")?;
        let VideoKind::Hevc { sps, .. } = &track.kind else {
            bail!("This clip is not HEVC.");
        };
        if track.samples.is_empty() {
            bail!("This clip has no pictures.");
        }
        if crate::plugins::encoder_program("video.hevc-decoder").is_none() {
            bail!(NO_DECODER);
        }
        let about = hevc::Sps::parse(sps)?;
        let id = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
        let session = Arc::new(Session::default());
        SESSIONS.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, session.clone());
        let opened = Opened { session: id, duration_ms: track.duration_ms(), width: about.width & !1, height: about.height & !1 };
        // The clip is fetched a few megabytes ahead of where the converter reads, on a
        // thread of its own: fetching a second of a clip takes about as long as playing it.
        let fetching = session.clone();
        std::thread::Builder::new().name("clip fetch".into()).spawn(move || {
            let mut fetched = 0u64;
            while !fetching.stop.load(Ordering::Relaxed) {
                let from = fetching.reading.load(Ordering::Relaxed);
                // A jump: from where the converter is now.
                if fetched < from || fetched > from + 2 * FETCH_AHEAD {
                    fetched = from;
                }
                if fetched >= size || fetched >= from + FETCH_AHEAD {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                let part = chat::PIECE.min(size - fetched) as usize;
                if ahead(fetched, part).is_err() {
                    std::thread::sleep(Duration::from_millis(500));
                }
                fetched += part as u64;
            }
        })?;
        std::thread::Builder::new().name("clip convert".into()).spawn(move || {
            let say = |kind: u8, body: &[u8]| {
                let mut message = Vec::with_capacity(body.len() + 1);
                message.push(kind);
                message.extend_from_slice(body);
                out.send(InvokeResponseBody::Raw(message)).is_ok()
            };
            if let Err(e) = stream(&movie, &session, &mut read, &say) {
                eprintln!("clip: {e:#}");
                say(SAYS_FAILED, format!("{e:#}").as_bytes());
            }
            if let Some(sessions) = SESSIONS.lock().unwrap().as_mut() {
                sessions.remove(&id);
            }
        })?;
        Ok(opened)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))
}

/// The viewer jumped to `ms` in the clip: converting goes on from there.
#[tauri::command]
pub fn clip_stream_seek(session: u64, ms: u64) {
    if let Some(s) = self::session(session) {
        s.at.store(ms, Ordering::Relaxed);
        *s.jump.lock().unwrap() = Some(ms);
    }
}

/// Where the viewer is in the clip, said about once a second.
#[tauri::command]
pub fn clip_stream_at(session: u64, ms: u64) {
    if let Some(s) = self::session(session) {
        s.at.store(ms, Ordering::Relaxed);
    }
}

#[tauri::command]
pub fn clip_stream_close(session: u64) {
    if let Some(s) = self::session(session) {
        s.stop.store(true, Ordering::Relaxed);
    }
}

/// Where each sample of a track starts, in the track's own time.
fn starts(samples: &[demux::Sample]) -> Vec<u64> {
    samples
        .iter()
        .scan(0u64, |at, s| {
            let start = *at;
            *at += s.duration as u64;
            Some(start)
        })
        .collect()
}

fn stream(movie: &Movie, session: &Session, read: &mut dyn FnMut(u64, usize) -> Result<Vec<u8>>, say: &dyn Fn(u8, &[u8]) -> bool) -> Result<()> {
    let track = movie.video.as_ref().context("This clip has no pictures.")?;
    let VideoKind::Hevc { sps, .. } = &track.kind else {
        bail!("This clip is not HEVC.");
    };
    let about = hevc::Sps::parse(sps)?;
    let (width, height) = (about.width & !1, about.height & !1);
    let gpu = Gpu::new(GpuPriority::Realtime)?;
    let total: u64 = track.samples.iter().map(|s| s.duration as u64).sum();
    let fps = ((track.samples.len() as u64 * track.timescale as u64 + total / 2) / total.max(1)).clamp(1, 240) as u32;
    let config = EncoderConfig {
        width,
        height,
        fps,
        bitrate_kbps: 12_000,
        profile: H264Profile::High,
        keyframe_interval_s: 2,
        // A steady look, a little under the best: it is watched from this PC's memory.
        tuning: Tuning { rate_control: RateControl::Quality { quality: 72 }, quality_vs_speed: Some(33), least_delay: true, ..Tuning::default() },
    };
    // The decoder and the encoder are started side by side: each is a program of its
    // own that takes most of a second to come up.
    let (decoder, encoder) = std::thread::scope(|s| {
        let device = EncoderDevice { device: &gpu.device, adapter_luid: gpu.adapter_luid, adapter_name: &gpu.adapter_name };
        let decoder = s.spawn(move || Started(decoder_on(&device, (width, height))));
        let encoder = crate::pipeline::video::clip_encoder(&gpu, &config);
        (decoder.join().map(|d| d.0).unwrap_or_else(|_| Err(anyhow!("The decoder could not be started."))), encoder)
    });
    let (mut decoder, mut encoder) = (decoder?, encoder?);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let ring: Vec<ID3D11Texture2D> = (0..RING)
        .map(|_| {
            let mut made = None;
            unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut made))? };
            made.context("no picture to encode from")
        })
        .collect::<Result<_>>()?;

    let video_at = starts(&track.samples);
    let to_ms = |ticks: u64| ticks * 1000 / track.timescale as u64;
    let audio_at = movie.audio.as_ref().map(|a| starts(&a.samples)).unwrap_or_default();
    let ticks = 10_000_000i64 / fps as i64;
    let (mut next, mut number, mut copied, mut submitted) = (0usize, 0u32, 0usize, 0i64);
    let (mut head_sent, mut ended) = (false, false);
    // The waits for the encoder are a millisecond each, which Windows otherwise makes
    // fifteen: four of them a picture made a second of a clip take four to convert.
    let _fine = FineTimer::new();
    while !session.stop.load(Ordering::Relaxed) {
        // A jump: decoding starts at the last picture it can start at, at or before
        // where the jump lands, and the pictures up to there are decoded only (keyframes
        // can be ten seconds apart, and encoding is the larger half of the work).
        // Taken in a line of its own: the lock is let go before the jump is looked at again.
        let jump = session.jump.lock().unwrap().take();
        if let Some(ms) = jump {
            let wanted = video_at.partition_point(|at| to_ms(*at) <= ms).saturating_sub(1);
            let from = (0..=wanted).rev().find(|n| track.samples[*n].sync).unwrap_or(0);
            ended = false;
            next = wanted;
            for n in from..wanted {
                let sample = &track.samples[n];
                session.reading.store(sample.offset, Ordering::Relaxed);
                let raw = read(sample.offset, sample.size as usize)?;
                decoder.decode(&annex_b(&raw, track, sample.sync), n as i64, |_, _| Ok(()))?;
                // Another jump, or the clip was closed: this one is given up.
                if session.stop.load(Ordering::Relaxed) || session.jump.lock().unwrap().is_some() {
                    break;
                }
            }
            continue;
        }
        if next >= track.samples.len() {
            if !ended {
                ended = true;
                if !say(SAYS_END, &[]) {
                    break;
                }
            }
            // A jump back may still come.
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        if to_ms(video_at[next]) > session.at.load(Ordering::Relaxed) + AHEAD_MS {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        // The pictures of this piece: about a second of them.
        let first = next;
        let until = video_at[first] + PIECE_MS * track.timescale as u64 / 1000;
        let mut last = first;
        while last + 1 < track.samples.len() && video_at[last + 1] < until {
            last += 1;
        }
        // Each piece can be started at: its first picture is a keyframe.
        encoder.force_keyframe();
        let mut sent: Vec<u32> = Vec::new();
        let mut made: Vec<(Vec<u8>, bool)> = Vec::new();
        let mut params: Option<(Vec<u8>, Vec<u8>)> = None;
        let mut take_out = |encoder: &mut aw_encode::h264::Encoder, made: &mut Vec<(Vec<u8>, bool)>| -> Result<()> {
            match encoder.poll()? {
                Some(EncoderEvent::Output(frame)) => {
                    if frame.keyframe && params.is_none() {
                        params = h264::parameter_sets(&frame.data);
                    }
                    made.push((h264::to_sample(&frame.data), frame.keyframe));
                }
                Some(_) => {}
                None => encoder.pause(),
            }
            Ok(())
        };
        for n in first..=last {
            let sample = &track.samples[n];
            session.reading.store(sample.offset, Ordering::Relaxed);
            // The first picture after a start or a jump is where decoding starts.
            let raw = read(sample.offset, sample.size as usize)?;
            let data = annex_b(&raw, track, sample.sync);
            let mut came = Vec::new();
            let (context, slots) = (&gpu.context, &ring);
            decoder.decode(&data, n as i64, |picture, _| {
                let slot = &slots[copied % RING];
                copied += 1;
                unsafe { context.CopyResource(slot, picture) };
                came.push(slot.clone());
                Ok(())
            })?;
            for picture in came {
                let waiting = Instant::now();
                while !encoder.wants_input() {
                    take_out(&mut encoder, &mut made)?;
                    if waiting.elapsed() > Duration::from_secs(10) {
                        bail!("The encoder stopped taking pictures.");
                    }
                }
                sent.push(sample.duration);
                encoder.submit(&picture, submitted * ticks, ticks)?;
                submitted += 1;
            }
            if session.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
        }
        // Everything handed in comes out again before the piece is made.
        let waiting = Instant::now();
        while made.len() < sent.len() {
            take_out(&mut encoder, &mut made)?;
            if waiting.elapsed() > Duration::from_secs(10) {
                bail!("The encoder did not give its pictures back.");
            }
        }
        next = last + 1;
        if made.is_empty() {
            continue;
        }
        if !head_sent {
            let (sps, pps) = params.clone().context("the encoder's first picture has no parameter sets")?;
            let (w, h) = h264::picture_size(&sps)?;
            let aac = movie.audio.as_ref().map(|a| format!(", mp4a.40.{}", (a.specific_config[0] >> 3).max(1))).unwrap_or_default();
            let kind = format!("video/mp4; codecs=\"avc1.{:02x}{:02x}{:02x}{aac}\"", sps[1], sps[2], sps[3]);
            let audio = movie.audio.as_ref().map(|a| AudioHead { sample_rate: a.sample_rate, channels: a.channels, specific_config: &a.specific_config, bitrate: a.bitrate, timescale: a.timescale });
            let head = fmp4::header(&VideoHead { sps: &sps, pps: &pps, width: w, height: h, timescale: track.timescale }, audio.as_ref());
            if !say(SAYS_KIND, kind.as_bytes()) || !say(SAYS_HEADER, &head) {
                break;
            }
            head_sent = true;
        }
        // The sound that belongs to the same stretch of time, copied as it is.
        let mut sound: Vec<(Vec<u8>, u32)> = Vec::new();
        let mut sound_from = 0u64;
        if let Some(a) = &movie.audio {
            let in_audio = |ticks: u64| ticks * a.timescale as u64 / track.timescale as u64;
            let from = audio_at.partition_point(|at| *at < in_audio(video_at[first]));
            let to = if next >= track.samples.len() { a.samples.len() } else { audio_at.partition_point(|at| *at < in_audio(video_at[next])) };
            sound_from = audio_at.get(from).copied().unwrap_or(0);
            for s in a.samples.get(from..to).unwrap_or(&[]) {
                sound.push((read(s.offset, s.size as usize)?, s.duration));
            }
        }
        let pictures: Vec<Piece> = made.iter().zip(&sent).map(|((data, sync), duration)| Piece { data, duration: *duration, sync: *sync }).collect();
        let heard: Vec<Piece> = sound.iter().map(|(data, duration)| Piece { data, duration: *duration, sync: true }).collect();
        number += 1;
        if !say(SAYS_PIECE, &fmp4::piece(number, &pictures, video_at[first], &heard, sound_from)) {
            break;
        }
    }
    Ok(())
}

/// The first picture of the HEVC clip at `source` as a small JPEG, with the clip's
/// picture size and its length in milliseconds.
pub fn thumbnail(source: &Path) -> Result<(Vec<u8>, u32, u32, u64)> {
    let mut file = std::fs::File::open(source)?;
    let movie = movie_of(&mut file)?;
    let track = movie.video.as_ref().context("This clip has no pictures.")?;
    let mut d = decoding(track)?;
    let (width, height) = d.size;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging: Option<ID3D11Texture2D> = None;
    unsafe { d.gpu.device.CreateTexture2D(&desc, None, Some(&mut staging))? };
    let staging = staging.context("no picture to read into")?;
    // Shrunk as it is read: every `step`th pixel, which is plenty for a thumbnail.
    let step = (width.max(height)).div_ceil(THUMB_SIDE).max(1) as usize;
    let (out_w, out_h) = (width as usize / step, height as usize / step);
    let mut made: Option<aw_capture::snapshot::Picture> = None;
    // The first picture comes with the first sample decoding can start at, or soon after.
    for (n, sample) in track.samples.iter().enumerate().take(30) {
        let data = annex_b(&read_sample(&mut file, sample.offset, sample.size)?, track, sample.sync);
        let context = &d.gpu.context;
        d.decoder.decode(&data, n as i64, |picture, _| {
            if made.is_some() {
                return Ok(());
            }
            unsafe {
                context.CopyResource(&staging, picture);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let pitch = mapped.RowPitch as usize;
                let luma = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * height as usize);
                let chroma = std::slice::from_raw_parts((mapped.pData as *const u8).add(pitch * height as usize), pitch * (height as usize / 2));
                let mut pixels = Vec::with_capacity(out_w * out_h * 4);
                for row in 0..out_h {
                    for col in 0..out_w {
                        let (x, y) = (col * step, row * step);
                        // BT.709, limited range, as the app's pictures are.
                        let l = (luma[y * pitch + x] as f32 - 16.0) * (255.0 / 219.0);
                        let at = (y / 2) * pitch + (x / 2) * 2;
                        let (u, v) = ((chroma[at] as f32 - 128.0) * (255.0 / 224.0), (chroma[at + 1] as f32 - 128.0) * (255.0 / 224.0));
                        let (r, g, b) = (l + 1.5748 * v, l - 0.1873 * u - 0.4681 * v, l + 1.8556 * u);
                        pixels.extend_from_slice(&[b.clamp(0.0, 255.0) as u8, g.clamp(0.0, 255.0) as u8, r.clamp(0.0, 255.0) as u8, 255]);
                    }
                }
                context.Unmap(&staging, 0);
                made = Some(aw_capture::snapshot::Picture { width: out_w as u32, height: out_h as u32, pixels });
            }
            Ok(())
        })?;
        if made.is_some() {
            break;
        }
    }
    let picture = made.context("This clip's first picture could not be decoded.")?;
    Ok((aw_capture::snapshot::jpeg_of_picture(&picture)?, width, height, track.duration_ms()))
}

/// The thumbnail of a video the page could not draw one of (an HEVC clip being sent):
/// taken in as a file of its own, as the page's thumbnails are.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MadeThumb {
    hash: String,
    size: u64,
    width: u32,
    height: u32,
    duration_ms: u64,
}

/// Makes the thumbnail of the staged video `hash`, if it is an HEVC clip and a plugin
/// that decodes it is on. None: there is nothing this PC can make one with.
#[tauri::command]
pub async fn clip_thumbnail(app: AppHandle, hash: String) -> Result<Option<MadeThumb>, String> {
    let social = app.state::<Arc<Social>>().inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Some(source) = social.staged_path(&hash) else {
            return Ok(None);
        };
        match thumbnail(&source) {
            Ok((jpeg, width, height, duration_ms)) if jpeg.len() as u64 <= chat::MAX_THUMB => {
                let made = social.stage_file(&jpeg).map_err(|e| format!("{e:#}"))?;
                Ok(Some(MadeThumb { hash: made, size: jpeg.len() as u64, width, height, duration_ms }))
            }
            Ok(_) => Ok(None),
            Err(e) => {
                eprintln!("clip: no thumbnail: {e:#}");
                Ok(None)
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
}
