//! Sound at any rate and channel count, made what every audio track in the app uses:
//! 48 kHz stereo. Used wherever decoded sound comes in (a camera's or stream's AAC) on
//! its way to an Opus or AAC encoder.

use crate::opus::RATE;

/// Sound at another rate or channel count, made 48 kHz stereo: mono doubled, the centre
/// and surround channels of 5.1 mixed into left and right, and the rate changed by linear
/// interpolation, which is plenty for a soundtrack.
pub struct Convert {
    rate: u32,
    channels: usize,
    /// Position of the next output sample in input frames, from `previous`.
    position: f64,
    /// The last input frame of the previous chunk, for interpolating across chunks.
    previous: Option<[f32; 2]>,
}

impl Convert {
    pub fn new(rate: u32, channels: u32) -> Self {
        Self {
            rate: rate.max(1),
            channels: channels.max(1) as usize,
            position: 0.0,
            previous: None,
        }
    }

    /// Interleaved samples in, interleaved 48 kHz stereo out.
    pub fn push(&mut self, input: &[f32]) -> Vec<f32> {
        let stereo: Vec<[f32; 2]> = input.chunks_exact(self.channels).map(stereo).collect();
        if self.rate == RATE {
            return stereo.into_iter().flatten().collect();
        }
        // Frame 0 is the previous chunk's last frame, so output can fall between chunks.
        let frames: Vec<[f32; 2]> = self.previous.into_iter().chain(stereo).collect();
        let Some(&last) = frames.last() else {
            return Vec::new();
        };
        let step = self.rate as f64 / RATE as f64;
        let mut out = Vec::with_capacity((frames.len() as f64 / step) as usize * 2 + 4);
        while self.position + 1.0 < frames.len() as f64 {
            let i = self.position as usize;
            let t = (self.position - i as f64) as f32;
            for (a, b) in frames[i].iter().zip(frames[i + 1]) {
                out.push(a + (b - a) * t);
            }
            self.position += step;
        }
        self.position -= (frames.len() - 1) as f64;
        self.previous = Some(last);
        out
    }
}

/// One frame as left and right. Channels come in Windows' order: front left, front
/// right, centre, LFE, back left, back right (AAC's 4.0 and 5.0 drop the ones they lack).
fn stereo(frame: &[f32]) -> [f32; 2] {
    const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match *frame {
        [mono] => [mono, mono],
        [l, r] => [l, r],
        [l, r, c] => [(l + HALF * c) / 1.707, (r + HALF * c) / 1.707],
        // 4.0: front left, front right, centre, back centre.
        [l, r, c, s] => {
            let gain = 1.0 / (1.0 + 2.0 * HALF);
            [(l + HALF * (c + s)) * gain, (r + HALF * (c + s)) * gain]
        }
        // 5.0 and 5.1; the LFE is left out, as stereo downmixes do.
        [l, r, c, ref rest @ ..] => {
            let (bl, br) = match *rest {
                [bl, br] => (bl, br),
                [_, bl, br, ..] => (bl, br),
                _ => (0.0, 0.0),
            };
            let gain = 1.0 / (1.0 + 2.0 * HALF);
            [(l + HALF * (c + bl)) * gain, (r + HALF * (c + br)) * gain]
        }
        _ => [0.0, 0.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampling_keeps_the_length_across_chunks() {
        let mut c = Convert::new(44_100, 1);
        let mut out = 0;
        for _ in 0..100 {
            out += c.push(&vec![0.5; 441]).len() / 2;
        }
        // One second of 44.1 kHz in, one second of 48 kHz out, give or take a frame.
        assert!((out as i64 - 48_000).abs() <= 2, "{out}");
    }

    #[test]
    fn mono_is_doubled_and_the_centre_reaches_both_sides() {
        assert_eq!(
            Convert::new(RATE, 1).push(&[0.25, -0.5]),
            [0.25, 0.25, -0.5, -0.5]
        );
        let surround = Convert::new(RATE, 6).push(&[0.0, 0.0, 0.5, 0.9, 0.0, 0.0]);
        assert!(surround[0] > 0.1 && (surround[0] - surround[1]).abs() < 1e-6);
        // Nothing louder than full scale comes out of a full-scale 5.1 frame.
        let loud = Convert::new(RATE, 6).push(&[1.0; 6]);
        assert!(loud.iter().all(|s| s.abs() <= 1.0), "{loud:?}");
    }
}
