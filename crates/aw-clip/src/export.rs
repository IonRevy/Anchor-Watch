//! Cutting a clip from the rewind cache into an MP4.
//!
//! Two passes over the recording. The first reads only when each frame arrived and was
//! captured, and works out the clip's timeline: it starts at the first picture shown at
//! the in point and ends after the last one before the out point. The second copies the
//! pictures into the file and decodes, places, mixes and encodes the sound as it goes.
//!
//! Both tracks start at the keyframe before the in point, and both edit lists skip to the
//! in point (sound also skips the AAC encoder's priming). Players that follow edit lists
//! (Chrome, VLC, editors) start exactly at the in point. Windows' own MP4 reader shifts
//! each track by its skip instead of trimming it: with the same skip on both tracks the
//! sound stays in step there too, give or take the 21 ms of priming.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use aw_cache::{Cache, Position, STREAM_VIDEO};
use aw_encode::aac::{self, AacEncoder};
use aw_encode::mf::MediaFoundation;
use opus::{Channels, Decoder};
use serde::Serialize;

use crate::h264;
use aw_proto::hevc;
use crate::mix::{self, Mixer};
use crate::mp4::{AudioConfig, AvcEntry, HevcEntry, Mp4Writer};

const VIDEO_TIMESCALE: u32 = 90_000;
const RATE: f64 = 48_000.0;
/// Sound can reach the viewer this long after the pictures it goes with.
const AUDIO_SLACK_MS: f64 = 1500.0;
/// Sound from just before the clip warms the Opus decoder up.
const AUDIO_LEAD_MS: f64 = 100.0;
const AAC_BITRATE: u32 = 192_000;
pub const MIN_CLIP_MS: f64 = 500.0;
/// About 1.4 GB at the Quality preset.
pub const MAX_CLIP_MS: f64 = 10.0 * 60_000.0;
/// The rewind cache dropped part of the clip between the two passes.
const MOVED_ON: &str = "The rewind cache moved on while the clip was being saved; try again.";
const TWO_KINDS: &str = "The recording changes between H.264 and HEVC, which one file cannot hold.";

pub struct ClipRequest {
    pub session: i64,
    /// In and out points on the stream's timeline: arrival times, ms since the Unix epoch.
    pub in_ms: f64,
    pub out_ms: f64,
    /// Each audio track's level as its slider shows it, 0 to 1 (squared, as the player
    /// does). Tracks without one play at full level.
    pub volumes: Vec<f32>,
    /// One track with everything mixed, or each track on its own (leaving out any at 0).
    pub mix: bool,
    pub path: PathBuf,
    /// Each AAC track's bitrate in bits per second; None for 192 kbit/s.
    pub audio_bitrate: Option<u32>,
    /// A whole recording rather than a clip: no 10-minute limit.
    pub recording: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipResult {
    pub duration_ms: f64,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
    pub video_frames: usize,
    /// The audio tracks written, by name.
    pub audio_tracks: Vec<String>,
}

/// When one record arrived and was captured, and where it sits in the cache.
struct Timing {
    /// Where the record starts, so the second pass can tell it is reading the same one.
    position: Position,
    stream: u8,
    arrival: f64,
    captured: f64,
}

/// One output audio track: its encoder, its MP4 track, and the source tracks in it.
struct Output {
    encoder: AacEncoder,
    track: usize,
    sources: Vec<usize>,
}

pub fn export(cache: &Arc<Cache>, request: &ClipRequest) -> Result<ClipResult> {
    let length = request.out_ms - request.in_ms;
    if length < MIN_CLIP_MS {
        bail!("A clip must be at least half a second long.");
    }
    if length > MAX_CLIP_MS && !request.recording {
        bail!("A clip can be up to 10 minutes long.");
    }
    let session = request.session;
    let info = cache
        .session_info(session)?
        .context("That stream is no longer in the rewind cache.")?;
    let keyframe = cache
        .keyframe_near(session, request.in_ms)?
        .context("Nothing from that moment is left in the rewind cache.")?;
    let timings = read_timings(
        cache,
        session,
        keyframe.position,
        request.out_ms + AUDIO_SLACK_MS,
    )?;

    // Pictures: from the keyframe to the out point, timed by capture.
    let video: Vec<usize> = (0..timings.len())
        .filter(|&i| timings[i].stream == STREAM_VIDEO && timings[i].arrival <= request.out_ms)
        .collect();
    if video.is_empty() {
        bail!("No pictures were recorded between those points.");
    }
    let video_times = presentation(video.iter().map(|&i| &timings[i]));
    // No picture at or after the in point (a gap in the recording): there is nothing of
    // the chosen stretch to show, and what came before it is not what was asked for.
    let Some(shown_from) = video
        .iter()
        .position(|&i| timings[i].arrival >= request.in_ms)
    else {
        bail!("No pictures were recorded between those points.");
    };
    // Both tracks' media starts here, at the keyframe; playback starts at `start`.
    let origin = video_times[0];
    let start = video_times[shown_from];
    let frame_ms = typical_frame_ms(&video_times);
    let end = video_times[video_times.len() - 1] + frame_ms;
    let duration_ms = end - start;
    let mut video_slot = vec![None; timings.len()];
    for (n, &i) in video.iter().enumerate() {
        video_slot[i] = Some(n);
    }

    // Sound: each track's packets heard between the start and the end.
    let stream_count = timings.iter().map(|t| t.stream as usize).max().unwrap_or(0);
    let track_count = info.tracks.len().max(stream_count);
    let names: Vec<String> = (0..track_count)
        .map(|t| {
            info.tracks
                .get(t)
                .cloned()
                .unwrap_or_else(|| format!("Track {}", t + 1))
        })
        .collect();
    let mut audio_slot = vec![None; timings.len()];
    for track in 0..track_count {
        let packets: Vec<usize> = (0..timings.len())
            .filter(|&i| timings[i].stream as usize == track + 1)
            .collect();
        let times = presentation(packets.iter().map(|&i| &timings[i]));
        for (&i, q) in packets.iter().zip(times) {
            if q >= origin - AUDIO_LEAD_MS && q < end {
                audio_slot[i] = Some((track, q));
            }
        }
    }
    let volumes: Vec<f32> = (0..track_count)
        .map(|t| {
            request
                .volumes
                .get(t)
                .copied()
                .unwrap_or(1.0)
                .clamp(0.0, 2.0)
        })
        .collect();
    let gains: Vec<f32> = volumes.iter().map(|v| v * v).collect();

    let _mf = MediaFoundation::start()?;
    let mut writer = Mp4Writer::create(&request.path)?;
    let video_track = writer.add_video(VIDEO_TIMESCALE);
    let groups: Vec<(String, Vec<usize>)> = if track_count == 0 {
        Vec::new()
    } else if request.mix {
        vec![(names.join(" + "), (0..track_count).collect())]
    } else {
        (0..track_count)
            .filter(|&t| volumes[t] > 0.0)
            .map(|t| (names[t].clone(), vec![t]))
            .collect()
    };
    let mut outputs = Vec::new();
    let mut audio_tracks = Vec::new();
    for (name, sources) in groups {
        let bitrate = request.audio_bitrate.unwrap_or(AAC_BITRATE);
        let encoder = AacEncoder::new(bitrate)?;
        let track = writer.add_audio(AudioConfig {
            name: name.clone(),
            sample_rate: aac::SAMPLE_RATE,
            channels: aac::CHANNELS as u16,
            specific_config: aac::audio_specific_config(),
            bitrate,
        });
        let lead_in = ((start - origin) * RATE / 1000.0).round() as u64;
        writer.set_skip(track, lead_in + aac::ENCODER_DELAY as u64);
        outputs.push(Output {
            encoder,
            track,
            sources,
        });
        audio_tracks.push(name);
    }
    let total_frames = ((end - origin) * RATE / 1000.0).round() as i64;
    let mut mixer = Mixer::new(&gains, total_frames);
    let mut decoders = (0..track_count)
        .map(|_| Decoder::new(aac::SAMPLE_RATE, Channels::Stereo))
        .collect::<Result<Vec<_>, _>>()
        .context("could not start an Opus decoder")?;
    let mut decoded = vec![0f32; 5760 * 2];

    // Second pass: the same records again, in the same order. The cache drops its oldest
    // stretch as the stream goes on, so if the first pass's records have started to go,
    // every picture and packet from here would be matched with another one's timing.
    let mut reader = cache.reader(session, keyframe.position);
    let mut entry = None;
    // What the pictures are, told from a keyframe's parameter sets: H.264, or the HEVC a
    // Studio recording can be made in. A recording is one or the other throughout.
    let mut is_hevc = None;
    let mut pending: Option<(Vec<u8>, f64, bool, u32)> = None;
    let (mut width, mut height) = (0, 0);
    for i in 0..timings.len() {
        let Some((at, record)) = reader.next_record()? else {
            bail!(MOVED_ON);
        };
        if at != timings[i].position {
            bail!(MOVED_ON);
        }
        if let Some(n) = video_slot[i] {
            let keyframe = record.is_keyframe();
            if keyframe && let Some((sps, pps)) = h264::parameter_sets(&record.data) {
                if is_hevc.replace(false) == Some(true) {
                    bail!(TWO_KINDS);
                }
                let (w, h) = h264::picture_size(&sps)?;
                if width == 0 {
                    (width, height) = (w, h);
                }
                entry = Some(writer.video_entry(
                    video_track,
                    AvcEntry {
                        sps,
                        pps,
                        width: w,
                        height: h,
                    },
                )?);
            } else if keyframe && let Some((vps, sps, pps)) = hevc::parameter_sets(&record.data) {
                if is_hevc.replace(true) == Some(false) {
                    bail!(TWO_KINDS);
                }
                let about = hevc::Sps::parse(&sps)?;
                if width == 0 {
                    (width, height) = (about.width, about.height);
                }
                entry = Some(writer.video_entry(video_track, HevcEntry { vps, sps, pps, about })?);
            }
            let Some(entry) = entry else {
                bail!(
                    "The recording's first picture has no parameter sets, so it cannot be copied."
                );
            };
            let time = video_times[n];
            if let Some((data, previous, sync, entry)) = pending.take() {
                writer.write_sample(video_track, &data, ticks(time - previous), sync, entry)?;
            }
            let sample = if is_hevc == Some(true) { hevc::to_sample(&record.data) } else { h264::to_sample(&record.data) };
            pending = Some((sample, time, keyframe, entry));
        } else if let Some((track, heard)) = audio_slot[i]
            && let Ok(frames) = decoders[track].decode_float(&record.data, &mut decoded, false)
        {
            let at = ((heard - origin) * RATE / 1000.0).round() as i64;
            mixer.place(track, at, &decoded[..frames * 2]);
            encode(&mut outputs, mixer.take_ready(), &mut writer)?;
        }
    }
    if let Some((data, previous, sync, entry)) = pending.take() {
        writer.write_sample(video_track, &data, ticks(end - previous), sync, entry)?;
    }
    encode(&mut outputs, mixer.take_rest(), &mut writer)?;
    for output in &mut outputs {
        // A frame of silence pushes the last real samples out of the encoder.
        let mut frames = output
            .encoder
            .push(&vec![0i16; aac::FRAME_SAMPLES as usize * 2])?;
        frames.extend(output.encoder.finish()?);
        for frame in frames {
            writer.write_sample(output.track, &frame, aac::FRAME_SAMPLES, true, 1)?;
        }
    }
    writer.set_skip(
        video_track,
        ((start - origin) * VIDEO_TIMESCALE as f64 / 1000.0).round() as u64,
    );
    let bytes = writer.finish(duration_ms.round() as u64)?;
    Ok(ClipResult {
        duration_ms,
        bytes,
        width,
        height,
        video_frames: video.len(),
        audio_tracks,
    })
}

/// Encodes the stretch the mixer handed out into each output.
fn encode(outputs: &mut [Output], tracks: Vec<Vec<f32>>, writer: &mut Mp4Writer) -> Result<()> {
    if tracks.first().is_none_or(Vec::is_empty) {
        return Ok(());
    }
    for output in outputs {
        let pcm = if let [only] = output.sources[..] {
            mix::to_i16(&tracks[only])
        } else {
            let sources: Vec<Vec<f32>> =
                output.sources.iter().map(|&t| tracks[t].clone()).collect();
            mix::to_i16(&mix::mix(&sources))
        };
        for frame in output.encoder.push(&pcm)? {
            writer.write_sample(output.track, &frame, aac::FRAME_SAMPLES, true, 1)?;
        }
    }
    Ok(())
}

fn read_timings(
    cache: &Arc<Cache>,
    session: i64,
    from: Position,
    until_ms: f64,
) -> Result<Vec<Timing>> {
    let mut reader = cache.reader(session, from);
    let mut timings = Vec::new();
    while let Some((at, record)) = reader.next_record()? {
        if record.time_ms > until_ms {
            break;
        }
        timings.push(Timing {
            position: at,
            stream: record.stream,
            arrival: record.time_ms,
            captured: record.captured_ms,
        });
    }
    Ok(timings)
}

/// One stream's capture times: the host's own where known. A repeated picture of a still
/// screen carries none; between two known ones, repeats are spaced evenly (the host sends
/// them at its frame rate), and before the first or after the last known one, the arrival
/// time is moved by the nearest known gap between arrival and capture. Always increasing.
fn presentation<'a>(timings: impl Iterator<Item = &'a Timing>) -> Vec<f64> {
    let timings: Vec<&Timing> = timings.collect();
    let known: Vec<usize> = (0..timings.len())
        .filter(|&i| timings[i].captured.is_finite())
        .collect();
    let mut times: Vec<f64> = Vec::with_capacity(timings.len());
    for (i, t) in timings.iter().enumerate() {
        let after = known.partition_point(|&k| k <= i);
        let before = after.checked_sub(1).map(|n| known[n]);
        let next = known.get(after).copied();
        let mut time = match (before, next) {
            (Some(b), _) if b == i => t.captured,
            (Some(b), Some(n)) => {
                let (from, to) = (timings[b].captured, timings[n].captured);
                from + (to - from) * (i - b) as f64 / (n - b) as f64
            }
            (Some(b), None) => t.arrival + timings[b].captured - timings[b].arrival,
            (None, Some(n)) => t.arrival + timings[n].captured - timings[n].arrival,
            (None, None) => t.arrival,
        };
        if let Some(&previous) = times.last()
            && time <= previous
        {
            time = previous + 0.1;
        }
        times.push(time);
    }
    times
}

/// The usual gap between pictures, for the last one's duration.
fn typical_frame_ms(times: &[f64]) -> f64 {
    let mut gaps: Vec<f64> = times
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|g| *g > 0.0)
        .collect();
    if gaps.is_empty() {
        return 1000.0 / 60.0;
    }
    gaps.sort_by(f64::total_cmp);
    gaps[gaps.len() / 2]
}

fn ticks(ms: f64) -> u32 {
    (ms * VIDEO_TIMESCALE as f64 / 1000.0).round().max(1.0) as u32
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use aw_cache::{FLAG_KEYFRAME, Limits, Record, SessionInfo};
    use aw_encode::opus::OpusTrackEncoder;

    use super::*;
    use crate::mp4::tests::{parse, u32_at};
    use crate::probe;

    const T0: f64 = 1_790_000_000_000.0;

    /// A still program that is only recorded is repeated four times a second, not at the
    /// frame rate: the repeats (which carry no capture time, and all show the picture
    /// before them) sit in order between the pictures that do, and each picture with a
    /// capture time keeps it.
    #[test]
    fn sparse_repeats_of_a_still_picture_keep_the_new_pictures_times() {
        let timing = |arrival: f64, captured: f64| Timing {
            position: Position { segment: 0, offset: 0 },
            stream: STREAM_VIDEO,
            arrival: T0 + arrival + 9.0,
            captured: if captured.is_nan() { captured } else { T0 + captured },
        };
        let mut timings = vec![timing(0.0, 0.0)];
        // Half a second at the frame rate, then four a second for five seconds.
        timings.extend((3..30).map(|n| timing(n as f64 * 1000.0 / 60.0, f64::NAN)));
        timings.extend((1..=20).map(|n| timing(500.0 + n as f64 * 250.0, f64::NAN)));
        timings.push(timing(5600.0, 5600.0));
        timings.push(timing(5616.7, 5616.7));
        let times = presentation(timings.iter());
        assert_eq!(times.len(), timings.len());
        assert_eq!(times[0], T0);
        assert_eq!(times[times.len() - 2], T0 + 5600.0);
        assert_eq!(times[times.len() - 1], T0 + 5616.7);
        assert!(times.windows(2).all(|w| w[1] > w[0]), "always increasing");
        // Repeats alone at the end (the recording stopped on a still picture) go by when
        // they arrived.
        let mut tail = vec![timing(0.0, 0.0)];
        tail.extend((1..=8).map(|n| timing(n as f64 * 250.0, f64::NAN)));
        let times = presentation(tail.iter());
        assert!((times[8] - (T0 + 2000.0)).abs() < 0.001, "{}", times[8] - T0);
    }
    /// The network delivers pictures 12 ms after capture, give or take 4.
    fn arrival(captured: f64, n: u64) -> f64 {
        captured + 12.0 + ((n * 7919) % 9) as f64 - 4.0
    }

    struct Rig {
        dir: PathBuf,
        cache: Option<Arc<Cache>>,
        session: i64,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            drop(self.cache.take());
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        fn cache(&self) -> &Arc<Cache> {
            self.cache.as_ref().unwrap()
        }

        fn clip(
            &self,
            name: &str,
            in_ms: f64,
            out_ms: f64,
            volumes: Vec<f32>,
            mix: bool,
        ) -> (ClipResult, PathBuf) {
            let path = self.dir.join(format!("{name}.mp4"));
            let result = export(
                self.cache(),
                &ClipRequest {
                    session: self.session,
                    in_ms,
                    out_ms,
                    volumes,
                    mix,
                    path: path.clone(),
                    audio_bitrate: None,
                    recording: false,
                },
            )
            .unwrap();
            (result, path)
        }
    }

    /// Six seconds of a 1280x720 60 fps stream with keyframes every 2 s, and two Opus
    /// tracks: Desktop is silent but for a click at 3.5 s, Microphone a quiet tone. Every
    /// tenth picture is a repeat with no capture time.
    fn record(name: &str) -> Rig {
        record_as(name, false)
    }

    /// The same, in H.264 or (`hevc`) with HEVC's parameter sets and NAL units.
    fn record_as(name: &str, hevc: bool) -> Rig {
        let dir = std::env::temp_dir().join(format!("aw-clip-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let limits = Limits {
            max_ms: 3_600_000.0,
            max_bytes: 1 << 30,
        };
        let cache = Cache::open(&dir.join("cache"), limits).unwrap().cache;
        let session = cache
            .begin(&SessionInfo {
                host_name: "Chris".into(),
                code: "K7Q-4MZ".into(),
                tracks: vec!["Desktop".into(), "Microphone".into()],
            })
            .unwrap();
        let sps = h264::testing::sps(100, 1280, 720);
        let mut records = Vec::new();
        for n in 0..360u64 {
            let captured = T0 + n as f64 * 1000.0 / 60.0;
            let key = n % 120 == 0;
            let mut data = Vec::new();
            if hevc {
                data = if key { aw_proto::hevc::testing::keyframe(0) } else { aw_proto::hevc::testing::picture(0) };
            } else {
                if key {
                    data.extend([0, 0, 0, 1]);
                    data.extend(&sps);
                    data.extend([0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80]);
                }
                data.extend([0, 0, 0, 1, if key { 0x65 } else { 0x41 }]);
            }
            data.extend((n as u32).to_be_bytes());
            records.push(Record {
                time_ms: arrival(captured, n),
                captured_ms: if n % 10 == 5 { f64::NAN } else { captured },
                stream: STREAM_VIDEO,
                flags: if key { FLAG_KEYFRAME } else { 0 },
                data,
            });
        }
        for (track, stream) in [(0, 1u8), (1, 2u8)] {
            let mut encoder = OpusTrackEncoder::new(128_000).unwrap();
            let mut pcm = vec![0f32; 48_000 * 6 * 2];
            if track == 0 {
                let click = (3.5 * 48_000.0) as usize;
                pcm[click * 2] = 0.9;
                pcm[click * 2 + 1] = 0.9;
            } else {
                for (i, s) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let v = (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.1;
                    s[0] = v;
                    s[1] = v;
                }
            }
            for packet in encoder.push(&pcm).unwrap() {
                let captured = T0 + packet.rtp_time as f64 / 48.0;
                records.push(Record {
                    time_ms: captured + 30.0,
                    captured_ms: captured,
                    stream,
                    flags: 0,
                    data: packet.data,
                });
            }
        }
        records.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
        for r in &records {
            cache.append(r).unwrap();
        }
        Rig {
            dir,
            cache: Some(cache),
            session,
        }
    }

    fn top(path: &Path) -> (Vec<u8>, Vec<crate::mp4::tests::Atom>) {
        let data = std::fs::read(path).unwrap();
        let atoms = parse(&data, 0..data.len());
        (data, atoms)
    }

    #[test]
    fn a_clip_copies_pictures_from_the_keyframe_and_starts_at_the_in_point() {
        let rig = record("pictures");
        // In when picture 150 (captured at 2.5 s) arrived; the keyframe before is picture
        // 120. Out at 4.512 s by arrival.
        let out = T0 + 4512.0;
        let (result, path) = rig.clip("pictures", arrival(T0 + 2500.0, 150), out, vec![], true);
        let captured = |n: u64| T0 + n as f64 * 1000.0 / 60.0;
        let last = (0..360)
            .filter(|&n| arrival(captured(n), n) <= out)
            .max()
            .unwrap();
        assert_eq!((result.width, result.height), (1280, 720));
        assert_eq!(result.video_frames as u64, last - 120 + 1);
        let expected = captured(last) + 1000.0 / 60.0 - captured(150);
        assert!(
            (result.duration_ms - expected).abs() < 0.01,
            "{} ms",
            result.duration_ms
        );
        assert_eq!(result.audio_tracks, ["Desktop + Microphone"]);

        let (data, atoms) = top(&path);
        let moov = atoms.iter().find(|a| a.kind == "moov").unwrap();
        let traks = moov.all("trak");
        assert_eq!(traks.len(), 2);
        let elst = traks[0].find("edts/elst").unwrap();
        assert_eq!(
            u32_at(&data, elst.body.start + 12),
            45_000,
            "skips 0.5 s of pictures"
        );
        // Durations come from capture times: all 1500 ticks (1/60 s), repeats too.
        let stts = traks[0].find("mdia/minf/stbl/stts").unwrap();
        let runs = u32_at(&data, stts.body.start + 4);
        assert!(runs <= 2, "{runs} different durations");
        assert_eq!(u32_at(&data, stts.body.start + 12), 1500);
    }

    #[test]
    fn an_hevc_recording_is_copied_with_its_three_parameter_sets() {
        use aw_proto::hevc::testing::{PPS_720, SPS_720, VPS_720};
        let rig = record_as("hevc", true);
        let (result, path) = rig.clip("hevc", T0 + 2500.0, T0 + 4500.0, vec![], true);
        assert_eq!((result.width, result.height), (1280, 720));
        let (data, atoms) = top(&path);
        let moov = atoms.iter().find(|a| a.kind == "moov").unwrap();
        let stsd = moov.all("trak")[0].find("mdia/minf/stbl/stsd").unwrap();
        let body = &data[stsd.body.clone()];
        assert_eq!(&body[12..16], b"hvc1", "one HEVC sample description");
        assert_eq!(u32_at(body, 4), 1);
        let at = body.windows(4).position(|w| w == b"hvcC").unwrap() + 4;
        // Version 1, Main profile, its compatibility and constraints, level 4.
        assert_eq!(&body[at..at + 13], &[1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 120]);
        // 4:2:0, 8 bits, one layer that nests, 4-byte lengths, three arrays.
        assert_eq!(&body[at + 16..at + 23], &[0xfd, 0xf8, 0xf8, 0, 0, 0x0f, 3]);
        let mut at = at + 23;
        for (kind, set) in [(32u8, VPS_720), (33, SPS_720), (34, PPS_720)] {
            assert_eq!(body[at], 0x80 | kind);
            assert_eq!(&body[at + 1..at + 5], &[0, 1, 0, set.len() as u8]);
            assert_eq!(&body[at + 5..at + 5 + set.len()], set);
            at += 5 + set.len();
        }
        // A sample is its slice alone, after its length: no parameter sets among them.
        let mdat = atoms.iter().find(|a| a.kind == "mdat").unwrap();
        assert_eq!(&data[mdat.body.start..mdat.body.start + 6], &[0, 0, 0, 6, 0x26, 0x01]);
    }

    #[test]
    fn windows_reads_the_clip_and_the_sound_lines_up() {
        let rig = record("sync");
        let (result, path) = rig.clip("sync", T0 + 2500.0, T0 + 4500.0, vec![1.0, 0.0], true);
        let probe = probe::probe(&path, true, None).unwrap();
        let video = probe.streams.iter().find(|s| s.kind == "video").unwrap();
        assert_eq!((video.width, video.height), (1280, 720));
        assert_eq!(video.samples, result.video_frames);
        let audio = probe.streams.iter().find(|s| s.kind == "audio").unwrap();
        assert_eq!((audio.sample_rate, audio.channels), (48_000, 2));
        assert!(audio.peak > 0.3, "the click survived: peak {}", audio.peak);

        // The click was captured at 3.5 s, with picture 210. Whatever Windows does with
        // the edit lists, the two must come out together: the clip's pictures start at
        // keyframe 120, one every 1/60 s.
        let picture_210 = video.first_ms.unwrap() + 90.0 * 1000.0 / 60.0;
        let heard = audio.loudest_ms.unwrap();
        let off = heard - picture_210;
        println!("click heard {off:+.1} ms from its picture (Windows' reader)");
        assert!(off.abs() < 30.0, "sound {off:+.1} ms off its picture");
    }

    #[test]
    fn edit_lists_start_both_tracks_at_the_in_point() {
        let rig = record("edits");
        let (_, path) = rig.clip("edits", T0 + 2500.0, T0 + 4500.0, vec![], true);
        let (data, atoms) = top(&path);
        let traks = atoms.iter().find(|a| a.kind == "moov").unwrap().all("trak");
        let skip = |t: usize| {
            let elst = traks[t].find("edts/elst").unwrap();
            u32_at(&data, elst.body.start + 12)
        };
        // Picture 150 (2.5 s) is shown first; the keyframe is picture 120 (2 s).
        assert_eq!(skip(0), 45_000, "0.5 s at 90 kHz");
        assert_eq!(
            skip(1),
            24_000 + aac::ENCODER_DELAY,
            "0.5 s at 48 kHz, and the priming"
        );
    }

    #[test]
    fn separate_tracks_leave_out_silenced_ones_and_keep_their_names() {
        let rig = record("separate");
        let (result, path) = rig.clip("separate", T0 + 1000.0, T0 + 3000.0, vec![0.0, 0.8], false);
        assert_eq!(result.audio_tracks, ["Microphone"]);
        let (result, path2) = rig.clip("separate2", T0 + 1000.0, T0 + 3000.0, vec![], false);
        assert_eq!(result.audio_tracks, ["Desktop", "Microphone"]);
        let probe = probe::probe(&path2, false, None).unwrap();
        assert_eq!(
            probe.streams.iter().filter(|s| s.kind == "audio").count(),
            2
        );
        let _ = path;
    }

    #[test]
    fn a_clip_before_the_first_keyframe_starts_at_it() {
        let rig = record("early");
        let (result, _) = rig.clip("early", T0 - 5000.0, T0 + 1000.0, vec![], true);
        assert!(
            (result.duration_ms - 1000.0).abs() < 20.0,
            "{} ms",
            result.duration_ms
        );
    }

    #[test]
    fn clips_must_be_a_sensible_length() {
        let rig = record("length");
        let request = |in_ms: f64, out_ms: f64| ClipRequest {
            session: rig.session,
            in_ms,
            out_ms,
            volumes: vec![],
            mix: true,
            path: rig.dir.join("x.mp4"),
            audio_bitrate: None,
            recording: false,
        };
        assert!(export(rig.cache(), &request(T0, T0 + 100.0)).is_err());
        assert!(export(rig.cache(), &request(T0, T0 + MAX_CLIP_MS + 1.0)).is_err());
    }

    #[test]
    fn capture_times_fill_in_for_repeats() {
        let timing = |arrival: f64, captured: f64| Timing {
            position: Position {
                segment: 0,
                offset: 0,
            },
            stream: 0,
            arrival,
            captured,
        };
        let timings = [
            timing(110.0, f64::NAN),
            timing(127.0, 117.0),
            timing(142.0, f64::NAN),
            timing(150.0, 150.0),
            timing(151.0, 149.0),
        ];
        let times = presentation(timings.iter());
        // Before the first known: arrival moved by its gap (10 ms). Between two known:
        // halfway.
        assert_eq!(times[..4], [100.0, 117.0, 133.5, 150.0]);
        assert!(times[4] > 150.0, "always increasing");
    }
}
