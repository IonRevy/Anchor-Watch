//! Places decoded audio packets on a clip's timeline, track by track, and hands out
//! stretches that are complete, with each track's gain applied.
//!
//! Packets are placed by their capture time, but a packet that follows on from the one
//! before (within half a packet) goes right after it: capture times wobble by a few
//! samples, and gaps or overlaps that small would click. Only a real jump (lost packets,
//! a reconnect) moves a track to where its time says. Memory stays small whatever the
//! clip's length: a stretch is handed out once every track is past it.

/// Interleaved stereo.
const CHANNELS: usize = 2;
/// A packet within this many frames of where the last one ended follows straight on.
const FOLLOW_ON: i64 = 480;
/// How far behind the newest packet the mixer waits before a stretch counts as complete.
const HOLD: i64 = 48_000;

pub struct Mixer {
    tracks: Vec<Line>,
    /// Frames before this have been handed out.
    taken: i64,
    /// The clip's length in frames.
    total: i64,
    /// The furthest frame any packet reached.
    latest: i64,
}

struct Line {
    gain: f32,
    /// Interleaved stereo from `taken` on.
    pcm: Vec<f32>,
    /// Where the next packet goes if it follows on.
    next: Option<i64>,
}

impl Mixer {
    /// `gains` are linear, one per track; `total` is the clip's length in frames.
    pub fn new(gains: &[f32], total: i64) -> Self {
        Self {
            tracks: gains
                .iter()
                .map(|&gain| Line {
                    gain,
                    pcm: Vec::new(),
                    next: None,
                })
                .collect(),
            taken: 0,
            total,
            latest: 0,
        }
    }

    /// Puts a decoded packet (interleaved stereo) for `track` that its time places at
    /// frame `at` of the clip (negative before the clip starts).
    pub fn place(&mut self, track: usize, at: i64, pcm: &[f32]) {
        let Some(line) = self.tracks.get_mut(track) else {
            return;
        };
        let frames = (pcm.len() / CHANNELS) as i64;
        let at = match line.next {
            Some(next) if (at - next).abs() <= FOLLOW_ON => next,
            _ => at,
        };
        line.next = Some(at + frames);
        self.latest = self.latest.max((at + frames).min(self.total));
        for (i, frame) in pcm.as_chunks::<CHANNELS>().0.iter().enumerate() {
            let pos = at + i as i64;
            if pos < self.taken || pos >= self.total {
                continue;
            }
            let index = ((pos - self.taken) as usize) * CHANNELS;
            if line.pcm.len() < index + CHANNELS {
                line.pcm.resize(index + CHANNELS, 0.0);
            }
            line.pcm[index..index + CHANNELS].copy_from_slice(frame);
        }
    }

    /// Each track's audio (gain applied) for the stretch every track is done with: up to a
    /// second behind the newest packet.
    pub fn take_ready(&mut self) -> Vec<Vec<f32>> {
        let until = (self.latest - HOLD).max(self.taken);
        self.take_until(until)
    }

    /// The rest of the clip, silence where nothing was placed.
    pub fn take_rest(&mut self) -> Vec<Vec<f32>> {
        self.take_until(self.total)
    }

    fn take_until(&mut self, until: i64) -> Vec<Vec<f32>> {
        let frames = (until - self.taken).max(0) as usize;
        self.taken += frames as i64;
        self.tracks
            .iter_mut()
            .map(|line| {
                let len = frames * CHANNELS;
                if line.pcm.len() < len {
                    line.pcm.resize(len, 0.0);
                }
                let rest = line.pcm.split_off(len);
                let mut out = std::mem::replace(&mut line.pcm, rest);
                for s in &mut out {
                    *s *= line.gain;
                }
                out
            })
            .collect()
    }
}

/// Sums tracks into one.
pub fn mix(tracks: &[Vec<f32>]) -> Vec<f32> {
    let len = tracks.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = vec![0.0; len];
    for track in tracks {
        for (o, s) in out.iter_mut().zip(track) {
            *o += s;
        }
    }
    out
}

/// To 16-bit, clipping what is too loud.
pub fn to_i16(pcm: &[f32]) -> Vec<i16> {
    pcm.iter()
        .map(|s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i16)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 20 ms packet of one value.
    fn packet(value: f32) -> Vec<f32> {
        vec![value; 960 * CHANNELS]
    }

    #[test]
    fn packets_follow_on_despite_wobbly_times() {
        let mut m = Mixer::new(&[1.0], 960 * 3);
        m.place(0, 0, &packet(0.1));
        m.place(0, 960 + 7, &packet(0.2)); // 7 frames late by its time
        m.place(0, 2 * 960 - 5, &packet(0.3)); // 5 early
        let out = m.take_rest().remove(0);
        assert_eq!(out.len(), 960 * 3 * CHANNELS);
        assert!(out[..960 * 2].iter().all(|&s| s == 0.1));
        assert!(
            out[960 * 2..960 * 4].iter().all(|&s| s == 0.2),
            "no gap, no overlap"
        );
        assert!(out[960 * 4..].iter().all(|&s| s == 0.3));
    }

    #[test]
    fn a_real_jump_leaves_silence() {
        let mut m = Mixer::new(&[1.0], 48_000);
        m.place(0, 0, &packet(0.5));
        m.place(0, 10_000, &packet(0.5)); // packets were lost
        let out = m.take_rest().remove(0);
        assert!(out[960 * 2..10_000 * 2].iter().all(|&s| s == 0.0));
        assert_eq!(out[10_000 * 2], 0.5);
    }

    #[test]
    fn gains_apply_and_tracks_mix() {
        let mut m = Mixer::new(&[0.5, 0.25], 960);
        m.place(0, 0, &packet(0.8));
        m.place(1, 0, &packet(0.8));
        let tracks = m.take_rest();
        assert_eq!(tracks[0][0], 0.4);
        assert_eq!(tracks[1][0], 0.2);
        assert!((mix(&tracks)[0] - 0.6).abs() < 1e-6);
        assert_eq!(to_i16(&[2.0, -2.0, 0.5]), [32767, -32767, 16384]);
    }

    #[test]
    fn audio_before_and_after_the_clip_is_cut() {
        let mut m = Mixer::new(&[1.0], 960);
        m.place(0, -480, &packet(0.1)); // half of it before the clip
        m.place(0, 480, &packet(0.2)); // half of it after
        let out = m.take_rest().remove(0);
        assert_eq!(out.len(), 960 * CHANNELS);
        assert!(out[..480 * 2].iter().all(|&s| s == 0.1));
        assert!(out[480 * 2..].iter().all(|&s| s == 0.2));
    }

    #[test]
    fn stretches_come_out_once_every_track_is_past_them() {
        let total = 48_000 * 10;
        let mut m = Mixer::new(&[1.0, 1.0], total);
        let mut taken = 0;
        for i in 0..250i64 {
            m.place(0, i * 960, &packet(0.1));
            m.place(1, i * 960, &packet(0.1));
            let ready = m.take_ready();
            assert_eq!(ready[0].len(), ready[1].len());
            taken += ready[0].len() / CHANNELS;
        }
        // 250 packets are 5 s; all but the last second is out, nothing twice.
        assert_eq!(taken as i64, 250 * 960 - HOLD);
        let rest = m.take_rest();
        assert_eq!((taken + rest[0].len() / CHANNELS) as i64, total);
    }
}
