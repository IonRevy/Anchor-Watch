//! Opus encoding for one audio track: 48 kHz stereo in, 20 ms packets out.

use anyhow::{Context, Result};
use opus::{Application, Bitrate, Channels, Encoder};

pub const RATE: u32 = 48_000;
/// Samples per channel in one 20 ms Opus frame at 48 kHz.
pub const FRAME_SAMPLES: usize = 960;

/// Collects arbitrary-sized chunks of interleaved stereo audio and turns them into
/// 20 ms Opus packets.
pub struct OpusTrackEncoder {
    encoder: Encoder,
    pending: Vec<f32>,
    out: Vec<u8>,
    /// Number of samples per channel encoded so far; the next packet's RTP timestamp.
    pub samples_encoded: u64,
}

pub struct OpusPacket {
    pub data: Vec<u8>,
    /// RTP timestamp at 48 kHz: samples per channel since the track started.
    pub rtp_time: u64,
}

impl OpusTrackEncoder {
    pub fn new(bitrate_bps: i32) -> Result<Self> {
        // RestrictedLowDelay drops the speech-only modes and their extra lookahead.
        let mut encoder = Encoder::new(RATE, Channels::Stereo, Application::LowDelay)
            .context("could not create an Opus encoder")?;
        encoder.set_bitrate(Bitrate::Bits(bitrate_bps))?;
        encoder.set_inband_fec(true)?;
        Ok(Self {
            encoder,
            pending: Vec::with_capacity(FRAME_SAMPLES * 4),
            out: vec![0; 4000],
            samples_encoded: 0,
        })
    }

    /// Adds interleaved stereo samples and returns every complete 20 ms packet.
    pub fn push(&mut self, stereo: &[f32]) -> Result<Vec<OpusPacket>> {
        self.pending.extend_from_slice(stereo);
        let frame = FRAME_SAMPLES * 2;
        let mut packets = Vec::new();
        while self.pending.len() >= frame {
            let len = self
                .encoder
                .encode_float(&self.pending[..frame], &mut self.out)?;
            packets.push(OpusPacket {
                data: self.out[..len].to_vec(),
                rtp_time: self.samples_encoded,
            });
            self.samples_encoded += FRAME_SAMPLES as u64;
            self.pending.drain(..frame);
        }
        Ok(packets)
    }

    /// The RTP timestamp the next pushed sample will have.
    pub fn next_sample_index(&self) -> u64 {
        self.samples_encoded + (self.pending.len() / 2) as u64
    }

    /// Lets `stereo_len` interleaved samples pass without encoding them, keeping the RTP
    /// timeline in step with real time while a track is not being sent.
    ///
    /// By counting, not by filling: a track that starts hours into a live session skips
    /// all of that time at once, which as samples would be gigabytes.
    pub fn skip(&mut self, stereo_len: usize) {
        let frame = FRAME_SAMPLES * 2;
        let total = self.pending.len() + stereo_len;
        let whole = total / frame;
        self.samples_encoded += (whole * FRAME_SAMPLES) as u64;
        // What is left is under one frame: the end of what was pending, then silence.
        let passed = (whole * frame).min(self.pending.len());
        self.pending.drain(..passed);
        self.pending.resize(total - whole * frame, 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Silence costs a few bytes a packet and sound many more, which is how a receiver
    /// that does not decode (the WHIP test server) can tell the mix is not silent.
    #[test]
    fn silence_is_small_and_sound_is_not() {
        let mean = |samples: &dyn Fn(usize) -> f32| {
            let mut enc = OpusTrackEncoder::new(128_000).unwrap();
            let pcm: Vec<f32> = (0..48_000 * 2).map(samples).collect();
            let packets = enc.push(&pcm).unwrap();
            packets.iter().map(|p| p.data.len()).sum::<usize>() / packets.len()
        };
        let silence = mean(&|_| 0.0);
        let tone =
            mean(&|i| 0.01 * ((i / 2) as f32 * std::f32::consts::TAU * 997.0 / 48_000.0).sin());
        assert!(
            silence < 20 && tone > 100,
            "silence {silence} bytes, a -40 dB tone {tone} bytes"
        );
    }

    #[test]
    fn makes_one_packet_per_20_ms() {
        let mut enc = OpusTrackEncoder::new(96_000).unwrap();
        let ten_ms = vec![0.1f32; 480 * 2];
        assert!(enc.push(&ten_ms).unwrap().is_empty());
        let packets = enc.push(&ten_ms).unwrap();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].rtp_time, 0);
        assert!(!packets[0].data.is_empty());
        let three = enc.push(&vec![0.0f32; 960 * 2 * 3]).unwrap();
        assert_eq!(
            three.iter().map(|p| p.rtp_time).collect::<Vec<_>>(),
            [960, 1920, 2880]
        );
    }

    #[test]
    fn skipping_keeps_the_timeline() {
        let mut enc = OpusTrackEncoder::new(96_000).unwrap();
        enc.push(&vec![0.0f32; 480 * 2]).unwrap();
        // 10 ms pending plus 50 ms skipped: three whole frames pass, 0 ms left over.
        enc.skip(2400 * 2);
        assert_eq!(enc.samples_encoded, 2880);
        let next = enc.push(&vec![0.0f32; 960 * 2]).unwrap();
        assert_eq!(next[0].rtp_time, 2880);
    }

    #[test]
    fn skipping_hours_takes_no_memory() {
        let mut enc = OpusTrackEncoder::new(96_000).unwrap();
        enc.push(&vec![0.5f32; 100 * 2]).unwrap();
        // Three hours and 7 samples: counted, never held.
        let three_hours = 3 * 3600 * RATE as usize;
        enc.skip((three_hours + 7) * 2);
        assert_eq!(enc.next_sample_index(), (100 + three_hours + 7) as u64);
        assert!(enc.pending.len() < FRAME_SAMPLES * 2);
        assert!(enc.pending.capacity() < FRAME_SAMPLES * 8);
        // A skip shorter than what is pending keeps the rest of it, in order.
        let mut enc = OpusTrackEncoder::new(96_000).unwrap();
        enc.push(&[vec![0.25f32; 1000 * 2], vec![0.75f32; 500 * 2]].concat())
            .unwrap();
        enc.skip(10 * 2);
        assert_eq!(enc.samples_encoded, 960);
        assert_eq!(enc.pending.len(), (1500 + 10 - 960) * 2);
        assert_eq!(enc.pending[0], 0.25);
        assert_eq!(enc.pending[(540 - 1) * 2], 0.75);
        assert_eq!(*enc.pending.last().unwrap(), 0.0);
    }
}
