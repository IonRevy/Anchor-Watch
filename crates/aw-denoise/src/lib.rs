//! Noise suppression for one channel of sound at 48 kHz: what is not a voice (a fan, a
//! keyboard, the street) is turned down, 10 ms at a time.
//!
//! - [`Suppressor`] is what does it to one frame. The one built in is [`Rnnoise`]
//!   (nnnoiseless, the Rust port of Xiph's RNNoise). Another can be brought in its place
//!   by implementing the trait: DeepFilterNet works in the same 10 ms steps.
//! - [`Stream`] is one channel going through a suppressor: sound comes in packets of any
//!   size and goes out in the same packets.
//!
//! A suppressor remembers what came before, so every channel of every microphone has a
//! stream of its own.

use std::collections::VecDeque;

use nnnoiseless::DenoiseState;

/// The only rate a suppressor works at.
pub const RATE: usize = 48_000;
/// One frame: 10 ms.
pub const FRAME: usize = 480;

const _: () = assert!(DenoiseState::FRAME_SIZE == FRAME);

/// Takes the noise out of one channel, a frame at a time.
pub trait Suppressor: Send {
    /// One frame of samples from -1 to 1, changed in place.
    fn process(&mut self, frame: &mut [f32; FRAME]);
}

/// RNNoise: a small recurrent network that tells voice from noise in 22 bands and turns
/// each band down by how much noise it holds. It works on two frames at a time, so what
/// comes out is what went in one frame (10 ms) before.
///
/// It is made for the noise of a room at a room's level: a fan or a PC 20 dB under the
/// voice goes down by 40 dB and more. A loud hiss with as much treble as bass is taken
/// for the "s" of a voice and stays.
pub struct Rnnoise {
    state: Box<DenoiseState<'static>>,
    /// The first frame's output fades in from nothing and is not to be used.
    started: bool,
    input: [f32; FRAME],
    /// How many frames in a row came in with no sound at all.
    still: u32,
}

/// RNNoise takes samples in the range of 16-bit sound.
const SCALE: f32 = 32768.0;
/// Under this a sample is no sound at all (a muted microphone gives zeros).
const NOTHING: f32 = 1e-10;
/// After this many frames of nothing (half a second) the network is left alone and nothing
/// goes out. Fed zeros after sound, what it remembers fades into numbers so small that a
/// processor works on them many times slower: a muted microphone took four times the
/// processor time of a talking one.
const STILL_FRAMES: u32 = 50;

impl Rnnoise {
    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
            started: false,
            input: [0.0; FRAME],
            still: 0,
        }
    }
}

impl Default for Rnnoise {
    fn default() -> Self {
        Self::new()
    }
}

impl Suppressor for Rnnoise {
    fn process(&mut self, frame: &mut [f32; FRAME]) {
        if frame.iter().all(|s| s.abs() < NOTHING) {
            self.still = self.still.saturating_add(1);
            if self.still > STILL_FRAMES {
                frame.fill(0.0);
                return;
            }
        } else {
            self.still = 0;
        }
        for (scaled, s) in self.input.iter_mut().zip(frame.iter()) {
            // A sample that is not a number would stay in what the network remembers.
            *scaled = if s.is_finite() { s * SCALE } else { 0.0 };
        }
        self.state.process_frame(frame, &self.input);
        if self.started {
            for s in frame.iter_mut() {
                *s /= SCALE;
            }
        } else {
            self.started = true;
            frame.fill(0.0);
        }
    }
}

/// One channel going through a suppressor. Packets that are whole frames (capture gives
/// 10 ms at a time) go straight through. Any other size is gathered into frames, and
/// from then on the sound comes out one frame (10 ms) late.
pub struct Stream {
    suppressor: Box<dyn Suppressor>,
    /// Sound that came in and is not a whole frame yet.
    waiting: Vec<f32>,
    /// Sound that is done and has not gone out yet.
    done: VecDeque<f32>,
    late: bool,
}

impl Stream {
    pub fn new(suppressor: Box<dyn Suppressor>) -> Self {
        Self {
            suppressor,
            waiting: Vec::with_capacity(FRAME),
            done: VecDeque::with_capacity(FRAME * 2),
            late: false,
        }
    }

    /// A stream through the built-in suppressor.
    pub fn rnnoise() -> Self {
        Self::new(Box::new(Rnnoise::new()))
    }

    /// How many samples late the gathering makes the sound, on top of the suppressor's
    /// own delay: none, or one frame.
    pub fn delay(&self) -> usize {
        if self.late { FRAME } else { 0 }
    }

    /// Suppresses the noise in one channel's samples, in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        if !self.late && samples.len().is_multiple_of(FRAME) {
            for frame in samples.as_chunks_mut::<FRAME>().0 {
                self.suppressor.process(frame);
            }
            return;
        }
        if !self.late {
            self.late = true;
            self.done.extend(std::iter::repeat_n(0.0, FRAME));
        }
        let mut frame = [0.0; FRAME];
        for &s in samples.iter() {
            self.waiting.push(s);
            if self.waiting.len() == FRAME {
                frame.copy_from_slice(&self.waiting);
                self.waiting.clear();
                self.suppressor.process(&mut frame);
                self.done.extend(frame);
            }
        }
        // What is done and what waits are always one frame more than what went out.
        let out = samples.len();
        for (s, done) in samples.iter_mut().zip(self.done.drain(..out)) {
            *s = done;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noise that is the same on every run, -1 to 1: white (as much of every frequency)
    /// or a room's (a fan, a PC: mostly low, a tenth as loud).
    struct Hiss(u32, f32);

    impl Hiss {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
        }

        fn room(&mut self) -> f32 {
            self.1 = self.1 * 0.9 + self.next() * 0.1;
            self.1
        }
    }

    /// Something like a voice: a 140 Hz note with its overtones, loudest around 500 and
    /// 1500 Hz as a vowel is, said in syllables (about four a second) with breaks.
    fn voice(i: usize) -> f32 {
        let t = i as f32 / RATE as f32;
        let pitch = 140.0 * (1.0 + 0.03 * (t * 2.0 * std::f32::consts::PI * 5.0).sin());
        let mut s = 0.0;
        for k in 1..=24 {
            let hz = pitch * k as f32;
            let formant = (-((hz - 500.0) / 250.0).powi(2)).exp()
                + 0.6 * (-((hz - 1500.0) / 400.0).powi(2)).exp()
                + 0.05;
            s += formant * (t * 2.0 * std::f32::consts::PI * hz).sin();
        }
        let syllable = (t * 2.0 * std::f32::consts::PI * 4.0)
            .sin()
            .max(0.0)
            .powf(0.5);
        s * syllable * 0.12
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
    }

    fn db(ratio: f32) -> f32 {
        20.0 * ratio.max(1e-9).log10()
    }

    fn run(mut samples: Vec<f32>, packet: usize) -> Vec<f32> {
        let mut stream = Stream::rnnoise();
        for p in samples.chunks_mut(packet) {
            stream.process(p);
        }
        samples
    }

    #[test]
    fn steady_noise_is_turned_down() {
        let mut hiss = Hiss(0x1234_5678, 0.0);
        let noise: Vec<f32> = (0..RATE * 3).map(|_| hiss.room() * 0.1).collect();
        let out = run(noise.clone(), FRAME);
        // After a second to settle.
        let down = db(rms(&out[RATE..]) / rms(&noise[RATE..]));
        println!("a room's noise at {:.0} dB: {down:.1} dB", db(rms(&noise)));
        assert!(down < -25.0, "{down}");
    }

    #[test]
    fn a_voice_in_noise_keeps_its_level_and_the_noise_between_words_goes() {
        let mut hiss = Hiss(0x9e37_79b9, 0.0);
        let clean: Vec<f32> = (0..RATE * 4).map(voice).collect();
        let noisy: Vec<f32> = clean.iter().map(|s| s + hiss.room() * 0.1).collect();
        let out = run(noisy.clone(), FRAME);
        // Frames by whether the voice sounds in them, after a second to settle. What
        // comes out is what went in one frame before (RNNoise works on two frames at a
        // time), and a frame beside a word holds some of the word.
        let level = |f: usize| rms(&clean[f * FRAME..(f + 1) * FRAME]);
        let (mut said_in, mut said_out, mut gap_in, mut gap_out) = (vec![], vec![], vec![], vec![]);
        for f in (RATE / FRAME)..(clean.len() / FRAME - 2) {
            let at = f * FRAME..(f + 1) * FRAME;
            let late = (f + 1) * FRAME..(f + 2) * FRAME;
            if level(f) > 0.05 {
                said_in.extend(&noisy[at]);
                said_out.extend(&out[late]);
            } else if (f - 1..=f + 1).all(|f| level(f) < 0.0005) {
                gap_in.extend(&noisy[at]);
                gap_out.extend(&out[late]);
            }
        }
        let said = db(rms(&said_out) / rms(&said_in));
        let gap = db(rms(&gap_out) / rms(&gap_in));
        println!(
            "voice at {:.0} dB: {said:.1} dB, noise between words: {gap:.1} dB",
            db(rms(&said_in))
        );
        assert!(said > -3.0, "the voice went down by {said} dB");
        assert!(
            gap < -12.0,
            "the noise between words went down by only {gap} dB"
        );
    }

    #[test]
    fn a_muted_microphone_is_left_alone_and_sound_comes_back_after_it() {
        let mut r = Rnnoise::new();
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.4
        };
        for _ in 0..100 {
            let mut f = [0.0f32; FRAME];
            f.iter_mut().for_each(|s| *s = noise());
            r.process(&mut f);
        }
        // Muted: after half a second nothing is worked on, and exactly nothing goes out.
        let began = std::time::Instant::now();
        for i in 0..6000 {
            let mut f = [0.0f32; FRAME];
            r.process(&mut f);
            if i > STILL_FRAMES as usize {
                assert!(f.iter().all(|s| *s == 0.0));
            }
        }
        // A minute of it takes far less than it did (seconds, on numbers too small).
        assert!(began.elapsed().as_millis() < 1500, "a minute of nothing took {:?}", began.elapsed());
        // Sound again: it comes out again.
        let mut loud = 0.0f32;
        for _ in 0..50 {
            let mut f = [0.0f32; FRAME];
            f.iter_mut().for_each(|s| *s = noise());
            r.process(&mut f);
            loud = loud.max(f.iter().fold(0.0, |m, s| m.max(s.abs())));
        }
        assert!(loud > 0.001, "nothing came out after the silence: {loud}");
    }

    #[test]
    fn the_first_frame_is_silent_and_nothing_is_ever_not_a_number() {
        let mut hiss = Hiss(7, 0.0);
        let mut samples: Vec<f32> = (0..FRAME * 4).map(|_| hiss.next() * 0.5).collect();
        samples[FRAME + 3] = f32::NAN;
        samples[FRAME * 2 + 9] = f32::INFINITY;
        let out = run(samples, FRAME);
        assert!(out[..FRAME].iter().all(|s| *s == 0.0));
        assert!(out.iter().all(|s| s.is_finite()));
        assert!(out[FRAME..].iter().any(|s| *s != 0.0));
    }

    #[test]
    fn packets_of_any_size_give_the_same_sound_a_frame_late() {
        let mut hiss = Hiss(99, 0.0);
        let sound: Vec<f32> = (0..FRAME * 40)
            .map(|i| voice(i) + hiss.room() * 0.1)
            .collect();
        let whole = run(sound.clone(), FRAME);
        // What a web page's audio thread gives (128), an odd size, and one sample at a time.
        for packet in [128, 441, 1, 1000] {
            let mut stream = Stream::rnnoise();
            let mut late = sound.clone();
            for p in late.chunks_mut(packet) {
                stream.process(p);
            }
            assert_eq!(stream.delay(), FRAME);
            assert!(late[..FRAME].iter().all(|s| *s == 0.0), "{packet}");
            assert_eq!(late[FRAME..], whole[..whole.len() - FRAME], "{packet}");
        }
        let mut stream = Stream::rnnoise();
        stream.process(&mut sound.clone()[..FRAME * 3]);
        assert_eq!(stream.delay(), 0);
    }

    /// Another suppressor in the built-in one's place, as a plugin would bring.
    #[test]
    fn a_stream_takes_any_suppressor() {
        struct Half;
        impl Suppressor for Half {
            fn process(&mut self, frame: &mut [f32; FRAME]) {
                frame.iter_mut().for_each(|s| *s *= 0.5);
            }
        }
        let mut stream = Stream::new(Box::new(Half));
        let mut samples = vec![1.0; FRAME * 2];
        stream.process(&mut samples);
        assert!(samples.iter().all(|s| *s == 0.5));
    }
}
