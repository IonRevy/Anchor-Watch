//! The sound for outputs, which take one audio track: the mix of the tracks that are sent
//! (`aw_mixer::MixBus`), taken every 20 ms on this thread's own clock and encoded as the
//! protocol wants it: Opus for WHIP, AAC for RTMP and SRT.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context;
use aw_clip::mix::to_i16;
use aw_encode::aac::{self, AacEncoder};
use aw_encode::mf::MediaFoundation;
use aw_encode::opus::{FRAME_SAMPLES, OpusTrackEncoder};
use aw_mixer::MixBus;
use aw_transport::host::AudioFrame;
use aw_transport::output::{AudioCodec, Output};

/// 128 kbit/s stereo, as each viewer track.
const BITRATE: u32 = 128_000;
const FRAME: Duration = Duration::from_millis(20);

pub struct OutputAudio {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// One of the two encoders, made on the thread that uses it (Media Foundation's AAC
/// encoder wants that).
enum Encoder {
    Opus(OpusTrackEncoder),
    Aac {
        encoder: AacEncoder,
        /// AAC frames out so far, the encoder's priming frame included.
        frames: u64,
        /// Last, so it shuts down after the encoder is gone.
        _mf: MediaFoundation,
    },
}

impl Encoder {
    fn new(codec: AudioCodec) -> anyhow::Result<Self> {
        Ok(match codec {
            AudioCodec::Opus => Encoder::Opus(OpusTrackEncoder::new(BITRATE as i32)?),
            AudioCodec::Aac => {
                let mf = MediaFoundation::start()?;
                // Settings > Studio > Output > Streaming's audio bitrate.
                let encoder = AacEncoder::new(crate::program::stream_audio_bitrate())
                    .context("could not start the AAC encoder")?;
                Encoder::Aac {
                    encoder,
                    frames: 0,
                    _mf: mf,
                }
            }
        })
    }

    /// 20 ms of the mix in; packets with their RTP time (48 kHz) out.
    fn push(&mut self, samples: &[f32]) -> Vec<(Vec<u8>, u64)> {
        match self {
            Encoder::Opus(encoder) => encoder
                .push(samples)
                .map(|ps| ps.into_iter().map(|p| (p.data, p.rtp_time)).collect())
                .unwrap_or_default(),
            Encoder::Aac {
                encoder, frames, ..
            } => {
                let mut out = Vec::new();
                for data in encoder.push(&to_i16(samples)).unwrap_or_default() {
                    // The first frame is the encoder's priming: silence before the first
                    // real sample. Leaving it out keeps the sound in time with the picture.
                    if *frames >= 1 {
                        out.push((data, (*frames - 1) * aac::FRAME_SAMPLES as u64));
                    }
                    *frames += 1;
                }
                out
            }
        }
    }
}

impl OutputAudio {
    /// Mixes into every one of `outputs` until dropped: the mix is encoded once for each
    /// kind of sound they take (AAC for RTMP and SRT, Opus for WHIP), and every output
    /// gets the packets of its kind. The bus keeps sound only while this runs.
    pub fn start(mix: Arc<MixBus>, outputs: Vec<Arc<Output>>) -> anyhow::Result<Self> {
        let mut codecs: Vec<AudioCodec> = Vec::new();
        for output in &outputs {
            let codec = output.protocol().audio();
            if !codecs.contains(&codec) {
                codecs.push(codec);
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready) = mpsc::sync_channel(1);
        let thread = {
            let stop = stop.clone();
            thread::Builder::new()
                .name("output audio".into())
                .spawn(move || {
                    let made: anyhow::Result<Vec<(AudioCodec, Encoder)>> = codecs
                        .into_iter()
                        .map(|codec| Ok((codec, Encoder::new(codec)?)))
                        .collect();
                    let mut encoders = match made {
                        Ok(e) => {
                            let _ = ready_tx.send(Ok(()));
                            e
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    mix.set_active(true);
                    let mut next = Instant::now() + FRAME;
                    while !stop.load(Ordering::Relaxed) {
                        let now = Instant::now();
                        if now < next {
                            thread::sleep(next - now);
                        }
                        next += FRAME;
                        let samples = mix.take(FRAME_SAMPLES);
                        for (codec, encoder) in &mut encoders {
                            for (data, rtp_time) in encoder.push(&samples) {
                                let frame = AudioFrame {
                                    data,
                                    rtp_time,
                                    captured: Some(SystemTime::now()),
                                };
                                for output in outputs.iter().filter(|o| o.protocol().audio() == *codec) {
                                    output.audio(frame.clone());
                                }
                            }
                        }
                    }
                    mix.set_active(false);
                })?
        };
        let started = Self {
            stop,
            thread: Some(thread),
        };
        ready.recv().context("the output's sound did not start")??;
        Ok(started)
    }
}

impl Drop for OutputAudio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RTMP's sequence header and SRT's ADTS headers describe what the encoder makes.
    #[test]
    fn outputs_describe_the_aac_this_makes() {
        assert_eq!(
            aac::audio_specific_config(),
            aw_transport::output::AAC_CONFIG.to_vec()
        );
    }

    /// The AAC path in time: 20 ms in at a time, 1024-sample frames out, the priming
    /// frame left out, RTP times counting from 0.
    #[test]
    fn aac_frames_come_out_with_their_times() {
        let mut encoder = Encoder::new(AudioCodec::Aac).unwrap();
        let tone: Vec<f32> = (0..FRAME_SAMPLES * 2)
            .map(|i| ((i / 2) as f32 * 0.05).sin() * 0.3)
            .collect();
        let mut times = Vec::new();
        for _ in 0..50 {
            times.extend(encoder.push(&tone).into_iter().map(|(data, t)| {
                assert!(!data.is_empty());
                t
            }));
        }
        // 1 s in: 46 frames of 1024, less the priming and what the encoder holds.
        assert!((40..=46).contains(&times.len()), "{}", times.len());
        assert_eq!(times[..3], [0, 1024, 2048]);
    }
}
