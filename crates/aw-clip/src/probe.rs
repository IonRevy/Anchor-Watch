//! Reads a clip back with Windows' own MP4 reader (Media Foundation's source reader): its
//! streams, how many samples each has, and for sound where it is loudest. For tests, and
//! for checking a clip by hand: `cargo run -p aw-clip --example probe -- clip.mp4`.

use std::path::Path;

use anyhow::{Context, Result};
use aw_encode::mf::{MediaFoundation, sample_bytes};
use serde::Serialize;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::HSTRING;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    pub streams: Vec<StreamProbe>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamProbe {
    /// "video", "audio" or "other".
    pub kind: &'static str,
    pub width: u32,
    pub height: u32,
    pub sample_rate: u32,
    pub channels: u32,
    /// Samples read: pictures for video, decoded buffers for sound.
    pub samples: usize,
    pub first_ms: Option<f64>,
    pub last_ms: Option<f64>,
    /// Decoded sound only: how long it plays, its loudest moment (ms from the start) and
    /// its peak (0 to 1).
    pub decoded_ms: f64,
    pub loudest_ms: Option<f64>,
    pub peak: f32,
    /// Decoded sound, with a tone frequency asked for: that tone's level, dBFS.
    pub tone_db: Option<f64>,
}

/// Opens `path` as Windows players do. With `decode_audio`, sound is decoded to find its
/// length and loudest moment, and with `tone_hz` how loud that one frequency is (to tell
/// a test tone apart from whatever else plays); pictures are only counted, never decoded.
pub fn probe(path: &Path, decode_audio: bool, tone_hz: Option<f64>) -> Result<Probe> {
    let _mf = MediaFoundation::start()?;
    let open = || unsafe {
        MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)
            .with_context(|| format!("Windows could not open {}", path.display()))
    };
    let mut streams = Vec::new();
    let reader = open()?;
    for index in 0u32.. {
        let Ok(native) = (unsafe { reader.GetNativeMediaType(index, 0) }) else {
            break;
        };
        let mut stream = StreamProbe::default();
        unsafe {
            let major = native.GetGUID(&MF_MT_MAJOR_TYPE)?;
            if major == MFMediaType_Video {
                stream.kind = "video";
                let size = native.GetUINT64(&MF_MT_FRAME_SIZE)?;
                stream.width = (size >> 32) as u32;
                stream.height = size as u32;
            } else if major == MFMediaType_Audio {
                stream.kind = "audio";
                stream.sample_rate = native.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
                stream.channels = native.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
            } else {
                stream.kind = "other";
            }
        }
        streams.push(stream);
    }
    drop(reader);

    // Each stream read on its own, from the start.
    for (index, stream) in streams.iter_mut().enumerate() {
        let index = index as u32;
        let reader = open()?;
        let decode = decode_audio && stream.kind == "audio";
        unsafe {
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(index, true)?;
            if decode {
                let pcm = MFCreateMediaType()?;
                pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                reader
                    .SetCurrentMediaType(index, None, &pcm)
                    .context("Windows cannot decode the sound")?;
            }
        }
        let mut decoded_frames = 0u64;
        let mut tone = tone_hz.map(|hz| Goertzel::new(hz, stream.sample_rate as f64));
        loop {
            let mut flags = 0u32;
            let mut time = 0i64;
            let mut sample = None;
            unsafe {
                reader.ReadSample(
                    index,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut time),
                    Some(&mut sample),
                )?;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
            let Some(sample) = sample else {
                continue;
            };
            let ms = time as f64 / 10_000.0;
            stream.samples += 1;
            stream.first_ms.get_or_insert(ms);
            stream.last_ms = Some(ms);
            if decode {
                let pcm = sample_bytes(&sample)?;
                let channels = stream.channels.max(1) as usize;
                for (i, frame) in pcm.chunks_exact(2 * channels).enumerate() {
                    let level = frame
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                        .max()
                        .unwrap_or(0) as f32
                        / 32768.0;
                    if let Some(tone) = tone.as_mut() {
                        let mono = frame
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|b| i16::from_le_bytes(*b) as f64 / 32768.0)
                            .sum::<f64>()
                            / channels as f64;
                        tone.push(mono);
                    }
                    if level > stream.peak {
                        stream.peak = level;
                        stream.loudest_ms =
                            Some(ms + i as f64 * 1000.0 / stream.sample_rate as f64);
                    }
                }
                decoded_frames += (pcm.len() / (2 * channels)) as u64;
            }
        }
        if decode {
            stream.decoded_ms = decoded_frames as f64 * 1000.0 / stream.sample_rate as f64;
            stream.tone_db = tone.map(|t| t.level_db());
        }
    }
    Ok(Probe { streams })
}

/// The level of one frequency over a whole stream (the Goertzel algorithm).
struct Goertzel {
    coefficient: f64,
    s1: f64,
    s2: f64,
    count: u64,
}

impl Goertzel {
    fn new(hz: f64, sample_rate: f64) -> Self {
        Self {
            coefficient: 2.0 * (std::f64::consts::TAU * hz / sample_rate).cos(),
            s1: 0.0,
            s2: 0.0,
            count: 0,
        }
    }

    fn push(&mut self, sample: f64) {
        let s = sample + self.coefficient * self.s1 - self.s2;
        self.s2 = self.s1;
        self.s1 = s;
        self.count += 1;
    }

    /// The tone's amplitude in dB relative to full scale.
    fn level_db(&self) -> f64 {
        let power = self.s1 * self.s1 + self.s2 * self.s2 - self.coefficient * self.s1 * self.s2;
        let amplitude = 2.0 * power.max(0.0).sqrt() / self.count.max(1) as f64;
        20.0 * amplitude.max(1e-12).log10()
    }
}
