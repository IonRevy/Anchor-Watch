//! Effects on one audio source of the Studio, applied one after another to its sound as it
//! is captured (interleaved stereo at 48 kHz):
//! - Gain: louder or quieter, in dB.
//! - Noise gate: silence while the source is quieter than a threshold (a keyboard, a fan
//!   between sentences).
//! - Compressor: what is louder than a threshold is turned down, so quiet and loud parts
//!   are nearer each other; the make-up gain brings the whole back up.
//! - Limiter: nothing gets past a ceiling.
//! - Equalizer: bass, middle and treble, each up or down.
//! - High-pass: takes out what is lower than a frequency (rumble, a desk being knocked).
//! - Noise suppression: what is not a voice is turned down (a fan, a PC, the street),
//!   while the voice sounds too. For a microphone; music is noise to it.
//!
//! A [`Chain`] keeps each effect's state from packet to packet. Changing an effect's
//! settings keeps its state; adding, removing or reordering effects starts them afresh.

use std::collections::BTreeMap;

use aw_denoise::Stream;
use serde::{Deserialize, Serialize};

use crate::plugin::PluginUnit;

use crate::{CHANNELS, RATE};

const _: () = assert!(aw_denoise::RATE == RATE);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AudioEffect {
    Gain {
        /// -30 to 30.
        db: f32,
    },
    NoiseGate {
        /// It opens when the sound is louder than this, and closes a little below it.
        threshold_db: f32,
        /// How fast it opens, how long it stays open after the sound drops, and how fast
        /// it closes.
        attack_ms: f32,
        hold_ms: f32,
        release_ms: f32,
    },
    Compressor {
        threshold_db: f32,
        /// How much what is over the threshold is turned down: 4 leaves a quarter of it.
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        makeup_db: f32,
    },
    Limiter {
        /// Nothing comes out louder than this, -30 to 0.
        ceiling_db: f32,
        release_ms: f32,
    },
    Equalizer {
        /// Below about 200 Hz, around 1 kHz, and above about 5 kHz: each -20 to 20.
        low_db: f32,
        mid_db: f32,
        high_db: f32,
    },
    HighPass {
        /// 20 to 500.
        hz: f32,
    },
    /// Nothing to set. The sound comes out 10 ms later than it went in.
    NoiseSuppression {},
    /// For a source that is everything the PC plays: other apps are left out of it. This
    /// does nothing to the sound that comes in; whoever captures the source reads it and
    /// captures without them (the Studio's `studio_audio`).
    LeaveOut {
        /// The apps that are audio sources of their own.
        #[serde(default)]
        sources: bool,
        /// These apps, by executable.
        #[serde(default)]
        apps: Vec<String>,
    },
    /// A plugin's audio filter (role `studio.audio-filter`), `<plugin id>/<part id>`, with its
    /// settings' values by key. The app's loader (`plugin::set_loader`) makes it; one it
    /// makes none for does nothing.
    Plugin {
        part: String,
        #[serde(default)]
        settings: BTreeMap<String, f32>,
    },
}

/// The gate closes this far below where it opens, so a sound hovering at the threshold
/// does not make it flutter.
const GATE_HYSTERESIS_DB: f32 = 4.0;

fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1e-9).log10()
}

fn finite(v: f32, low: f32, high: f32, otherwise: f32) -> f32 {
    if v.is_finite() {
        v.clamp(low, high)
    } else {
        otherwise
    }
}

/// How much of the way a smoothed value goes in one sample, to get there in about `ms`.
fn step(ms: f32) -> f32 {
    let samples = finite(ms, 0.01, 10_000.0, 10.0) * RATE as f32 / 1000.0;
    1.0 - (-1.0 / samples).exp()
}

/// A second-order filter (the Audio EQ Cookbook's), with one state for each channel.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [[f32; 2]; CHANNELS],
}

#[derive(Clone, Copy)]
enum Shape {
    LowShelf,
    Peak,
    HighShelf,
    HighPass,
}

impl Biquad {
    fn set(&mut self, shape: Shape, hz: f32, db: f32, q: f32) {
        let a = 10f32.powf(db / 40.0);
        let w = 2.0 * std::f32::consts::PI * hz / RATE as f32;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let (b, a0, a1, a2) = match shape {
            Shape::Peak => (
                [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
                1.0 + alpha / a,
                -2.0 * cos,
                1.0 - alpha / a,
            ),
            Shape::LowShelf => {
                let r = 2.0 * a.sqrt() * alpha;
                (
                    [
                        a * ((a + 1.0) - (a - 1.0) * cos + r),
                        2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                        a * ((a + 1.0) - (a - 1.0) * cos - r),
                    ],
                    (a + 1.0) + (a - 1.0) * cos + r,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - r,
                )
            }
            Shape::HighShelf => {
                let r = 2.0 * a.sqrt() * alpha;
                (
                    [
                        a * ((a + 1.0) + (a - 1.0) * cos + r),
                        -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                        a * ((a + 1.0) + (a - 1.0) * cos - r),
                    ],
                    (a + 1.0) - (a - 1.0) * cos + r,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - r,
                )
            }
            Shape::HighPass => (
                [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0],
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
        };
        self.b = [b[0] / a0, b[1] / a0, b[2] / a0];
        self.a = [a1 / a0, a2 / a0];
    }

    fn run(&mut self, samples: &mut [f32]) {
        for frame in samples.chunks_exact_mut(CHANNELS) {
            for (x, z) in frame.iter_mut().zip(self.z.iter_mut()) {
                let y = self.b[0] * *x + z[0];
                z[0] = self.b[1] * *x - self.a[0] * y + z[1];
                z[1] = self.b[2] * *x - self.a[1] * y;
                *x = y;
            }
        }
    }
}

/// One effect with what it remembers between packets.
enum Unit {
    Gain {
        gain: f32,
    },
    Gate {
        open: f32,
        close: f32,
        attack: f32,
        release: f32,
        hold: usize,
        /// How far open it is, 0 to 1, and for how many more samples it is held open.
        level: f32,
        held: usize,
        is_open: bool,
    },
    Compressor {
        threshold_db: f32,
        slope: f32,
        attack: f32,
        release: f32,
        makeup: f32,
        /// The sound's smoothed peak.
        envelope: f32,
    },
    Limiter {
        ceiling: f32,
        release: f32,
        gain: f32,
    },
    Equalizer {
        bands: [Biquad; 3],
    },
    HighPass {
        filter: Biquad,
    },
    Suppress {
        /// A suppressor remembers what it heard, so each channel has its own.
        channels: [Stream; CHANNELS],
        /// One channel's samples, out of the interleaved ones and back.
        one: Vec<f32>,
    },
    Plugin(Box<PluginUnit>),
    /// An effect that is not done to the sound.
    Nothing,
}

impl Unit {
    fn new(effect: &AudioEffect) -> Self {
        let mut unit = match effect {
            AudioEffect::Gain { .. } => Unit::Gain { gain: 1.0 },
            AudioEffect::NoiseGate { .. } => Unit::Gate {
                open: 0.0,
                close: 0.0,
                attack: 1.0,
                release: 1.0,
                hold: 0,
                level: 0.0,
                held: 0,
                is_open: false,
            },
            AudioEffect::Compressor { .. } => Unit::Compressor {
                threshold_db: 0.0,
                slope: 0.0,
                attack: 1.0,
                release: 1.0,
                makeup: 1.0,
                envelope: 0.0,
            },
            AudioEffect::Limiter { .. } => Unit::Limiter {
                ceiling: 1.0,
                release: 1.0,
                gain: 1.0,
            },
            AudioEffect::Equalizer { .. } => Unit::Equalizer {
                bands: [Biquad::default(); 3],
            },
            AudioEffect::HighPass { .. } => Unit::HighPass {
                filter: Biquad::default(),
            },
            AudioEffect::NoiseSuppression {} => Unit::Suppress {
                channels: std::array::from_fn(|_| Stream::rnnoise()),
                one: Vec::new(),
            },
            AudioEffect::Plugin { part, settings } => return Unit::Plugin(Box::new(PluginUnit::new(part, settings))),
            AudioEffect::LeaveOut { .. } => Unit::Nothing,
        };
        unit.set(effect);
        unit
    }

    /// Takes an effect's settings. False if the effect is of another kind than this.
    fn set(&mut self, effect: &AudioEffect) -> bool {
        match (self, effect) {
            (Unit::Gain { gain }, AudioEffect::Gain { db }) => {
                *gain = db_to_gain(finite(*db, -60.0, 30.0, 0.0));
            }
            (
                Unit::Gate {
                    open,
                    close,
                    attack,
                    release,
                    hold,
                    ..
                },
                AudioEffect::NoiseGate {
                    threshold_db,
                    attack_ms,
                    hold_ms,
                    release_ms,
                },
            ) => {
                let threshold = finite(*threshold_db, -96.0, 0.0, -40.0);
                *open = db_to_gain(threshold);
                *close = db_to_gain(threshold - GATE_HYSTERESIS_DB);
                *attack = step(*attack_ms);
                *release = step(*release_ms);
                *hold = (finite(*hold_ms, 0.0, 5000.0, 200.0) * RATE as f32 / 1000.0) as usize;
            }
            (
                Unit::Compressor {
                    threshold_db: threshold,
                    slope,
                    attack,
                    release,
                    makeup,
                    ..
                },
                AudioEffect::Compressor {
                    threshold_db,
                    ratio,
                    attack_ms,
                    release_ms,
                    makeup_db,
                },
            ) => {
                *threshold = finite(*threshold_db, -60.0, 0.0, -18.0);
                *slope = 1.0 - 1.0 / finite(*ratio, 1.0, 30.0, 4.0);
                *attack = step(*attack_ms);
                *release = step(*release_ms);
                *makeup = db_to_gain(finite(*makeup_db, -30.0, 30.0, 0.0));
            }
            (
                Unit::Limiter {
                    ceiling, release, ..
                },
                AudioEffect::Limiter {
                    ceiling_db,
                    release_ms,
                },
            ) => {
                *ceiling = db_to_gain(finite(*ceiling_db, -30.0, 0.0, -1.0));
                *release = step(*release_ms);
            }
            (
                Unit::Equalizer { bands },
                AudioEffect::Equalizer {
                    low_db,
                    mid_db,
                    high_db,
                },
            ) => {
                let db = |v: &f32| finite(*v, -20.0, 20.0, 0.0);
                bands[0].set(Shape::LowShelf, 200.0, db(low_db), 0.707);
                bands[1].set(Shape::Peak, 1000.0, db(mid_db), 0.8);
                bands[2].set(Shape::HighShelf, 5000.0, db(high_db), 0.707);
            }
            (Unit::HighPass { filter }, AudioEffect::HighPass { hz }) => {
                filter.set(Shape::HighPass, finite(*hz, 20.0, 500.0, 80.0), 0.0, 0.707);
            }
            (Unit::Suppress { .. }, AudioEffect::NoiseSuppression {}) => {}
            (Unit::Plugin(unit), AudioEffect::Plugin { part, settings }) => return unit.set(part, settings),
            (Unit::Nothing, AudioEffect::LeaveOut { .. }) => {}
            _ => return false,
        }
        true
    }

    fn run(&mut self, samples: &mut [f32]) {
        match self {
            Unit::Gain { gain } => {
                for s in samples.iter_mut() {
                    *s *= *gain;
                }
            }
            Unit::Gate {
                open,
                close,
                attack,
                release,
                hold,
                level,
                held,
                is_open,
            } => {
                for frame in samples.chunks_exact_mut(CHANNELS) {
                    let peak = frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                    if peak >= *open {
                        *is_open = true;
                        *held = *hold;
                    } else if peak < *close && *is_open {
                        if *held > 0 {
                            *held -= 1;
                        } else {
                            *is_open = false;
                        }
                    }
                    let (to, by) = if *is_open { (1.0, *attack) } else { (0.0, *release) };
                    *level += (to - *level) * by;
                    for s in frame.iter_mut() {
                        *s *= *level;
                    }
                }
            }
            Unit::Compressor {
                threshold_db,
                slope,
                attack,
                release,
                makeup,
                envelope,
            } => {
                for frame in samples.chunks_exact_mut(CHANNELS) {
                    let peak = frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                    let by = if peak > *envelope { *attack } else { *release };
                    *envelope += (peak - *envelope) * by;
                    let over = gain_to_db(*envelope) - *threshold_db;
                    let gain = if over > 0.0 {
                        db_to_gain(-over * *slope)
                    } else {
                        1.0
                    } * *makeup;
                    for s in frame.iter_mut() {
                        *s *= gain;
                    }
                }
            }
            Unit::Limiter {
                ceiling,
                release,
                gain,
            } => {
                for frame in samples.chunks_exact_mut(CHANNELS) {
                    let peak = frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                    let wanted = if peak > *ceiling { *ceiling / peak } else { 1.0 };
                    // Down at once, back up gradually.
                    if wanted < *gain {
                        *gain = wanted;
                    } else {
                        *gain += (wanted - *gain) * *release;
                    }
                    for s in frame.iter_mut() {
                        *s = (*s * *gain).clamp(-*ceiling, *ceiling);
                    }
                }
            }
            Unit::Equalizer { bands } => {
                for band in bands {
                    band.run(samples);
                }
            }
            Unit::HighPass { filter } => filter.run(samples),
            Unit::Suppress { channels, one } => {
                for (c, stream) in channels.iter_mut().enumerate() {
                    one.clear();
                    one.extend(samples.iter().skip(c).step_by(CHANNELS));
                    stream.process(one);
                    for (s, done) in samples.iter_mut().skip(c).step_by(CHANNELS).zip(one.iter()) {
                        *s = *done;
                    }
                }
            }
            Unit::Plugin(unit) => unit.run(samples),
            Unit::Nothing => {}
        }
    }
}

/// A source's effects, in the order they are applied.
#[derive(Default)]
pub struct Chain {
    units: Vec<Unit>,
}

impl Chain {
    pub fn new(effects: &[AudioEffect]) -> Self {
        let mut chain = Self::default();
        chain.set(effects);
        chain
    }

    /// Takes the effects as they are now. The same kinds in the same order keep what
    /// they remember (a gate stays open, a filter does not click); anything else starts
    /// afresh.
    pub fn set(&mut self, effects: &[AudioEffect]) {
        let same = self.units.len() == effects.len()
            && self.units.iter_mut().zip(effects).all(|(u, e)| u.set(e));
        if !same {
            self.units = effects.iter().map(Unit::new).collect();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    /// Applies every effect to interleaved stereo samples, in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        for unit in &mut self.units {
            unit.run(samples);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One second of a sine, stereo.
    fn tone(hz: f32, level: f32) -> Vec<f32> {
        (0..RATE)
            .flat_map(|i| {
                let s = (i as f32 * hz * 2.0 * std::f32::consts::PI / RATE as f32).sin() * level;
                [s, s]
            })
            .collect()
    }

    /// The peak of the last tenth of a second: what an effect settles at.
    fn settled(samples: &[f32]) -> f32 {
        samples[samples.len() - RATE / 10 * CHANNELS..]
            .iter()
            .fold(0.0, |m, s| m.max(s.abs()))
    }

    fn run(effects: &[AudioEffect], mut samples: Vec<f32>) -> Vec<f32> {
        let mut chain = Chain::new(effects);
        // In packets of 10 ms, as capture delivers.
        for packet in samples.chunks_mut(RATE / 100 * CHANNELS) {
            chain.process(packet);
        }
        samples
    }

    #[test]
    fn gain_is_in_decibels() {
        let out = run(&[AudioEffect::Gain { db: 6.0206 }], tone(440.0, 0.25));
        assert!((settled(&out) - 0.5).abs() < 0.005, "{}", settled(&out));
        let out = run(&[AudioEffect::Gain { db: f32::NAN }], tone(440.0, 0.25));
        assert!((settled(&out) - 0.25).abs() < 0.005);
    }

    #[test]
    fn a_gate_lets_loud_sound_through_and_silences_quiet_sound() {
        let gate = [AudioEffect::NoiseGate {
            threshold_db: -30.0,
            attack_ms: 5.0,
            hold_ms: 50.0,
            release_ms: 50.0,
        }];
        assert!(settled(&run(&gate, tone(440.0, 0.01))) < 0.0005, "-40 dB is gated");
        assert!((settled(&run(&gate, tone(440.0, 0.5))) - 0.5).abs() < 0.01, "-6 dB passes");
        // Loud, then quiet: it closes after the hold and the release.
        let mut both = tone(440.0, 0.5);
        both.extend(tone(440.0, 0.01));
        assert!(settled(&run(&gate, both)) < 0.0005);
    }

    #[test]
    fn a_compressor_turns_down_what_is_over_its_threshold() {
        let compressor = [AudioEffect::Compressor {
            threshold_db: -20.0,
            ratio: 4.0,
            attack_ms: 5.0,
            release_ms: 100.0,
            makeup_db: 0.0,
        }];
        // 0 dB in: 20 dB over, a quarter of it stays: -15 dB out.
        let out = settled(&run(&compressor, tone(440.0, 1.0)));
        assert!((gain_to_db(out) + 15.0).abs() < 1.0, "{}", gain_to_db(out));
        // Under the threshold: left alone.
        let out = settled(&run(&compressor, tone(440.0, 0.05)));
        assert!((out - 0.05).abs() < 0.002);
    }

    #[test]
    fn a_limiter_lets_nothing_past_its_ceiling() {
        let limiter = [AudioEffect::Limiter {
            ceiling_db: -6.0,
            release_ms: 60.0,
        }];
        let out = run(&limiter, tone(440.0, 1.0));
        let ceiling = db_to_gain(-6.0);
        assert!(out.iter().all(|s| s.abs() <= ceiling + 1e-6));
        assert!(settled(&out) > ceiling * 0.9);
        assert!((settled(&run(&limiter, tone(440.0, 0.1))) - 0.1).abs() < 0.002);
    }

    #[test]
    fn the_equalizer_and_the_high_pass_work_on_their_own_frequencies() {
        let flat = [AudioEffect::Equalizer {
            low_db: 0.0,
            mid_db: 0.0,
            high_db: 0.0,
        }];
        assert!((settled(&run(&flat, tone(1000.0, 0.3))) - 0.3).abs() < 0.003);
        let bass = [AudioEffect::Equalizer {
            low_db: 12.0,
            mid_db: 0.0,
            high_db: 0.0,
        }];
        assert!(settled(&run(&bass, tone(60.0, 0.1))) > 0.3, "bass is brought up");
        assert!((settled(&run(&bass, tone(6000.0, 0.1))) - 0.1).abs() < 0.01, "treble is not");

        let rumble = [AudioEffect::HighPass { hz: 120.0 }];
        assert!(settled(&run(&rumble, tone(30.0, 0.5))) < 0.05);
        assert!((settled(&run(&rumble, tone(2000.0, 0.5))) - 0.5).abs() < 0.01);
    }

    #[test]
    fn noise_suppression_works_on_each_channel_by_itself() {
        // A room's noise (mostly low) on the left, nothing on the right.
        let (mut seed, mut low) = (0x2545_f491u32, 0.0f32);
        let noise: Vec<f32> = (0..RATE * 2)
            .flat_map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                low = low * 0.9 + (seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * 0.01;
                [low, 0.0]
            })
            .collect();
        let before = settled(&noise);
        let out = run(&[AudioEffect::NoiseSuppression {}], noise);
        assert!(settled(&out) < before * 0.1, "{} of {before}", settled(&out));
        assert!(out.iter().skip(1).step_by(CHANNELS).all(|s| *s == 0.0), "the right stays silent");

        // Packets that are not whole frames come out as long as they went in.
        let mut chain = Chain::new(&[AudioEffect::NoiseSuppression {}]);
        let mut odd = tone(440.0, 0.2)[..441 * CHANNELS].to_vec();
        chain.process(&mut odd);
        assert_eq!(odd.len(), 441 * CHANNELS);
        assert!(odd.iter().all(|s| s.is_finite()));

        let json = serde_json::to_value(AudioEffect::NoiseSuppression {}).unwrap();
        assert_eq!(json, serde_json::json!({ "kind": "noiseSuppression" }));
        assert_eq!(serde_json::from_value::<AudioEffect>(json).unwrap(), AudioEffect::NoiseSuppression {});
    }

    #[test]
    fn changed_settings_keep_what_an_effect_remembers() {
        let gate = |threshold_db| AudioEffect::NoiseGate {
            threshold_db,
            attack_ms: 5.0,
            hold_ms: 5000.0,
            release_ms: 50.0,
        };
        let mut chain = Chain::new(&[gate(-30.0)]);
        let mut loud = tone(440.0, 0.5);
        chain.process(&mut loud);
        // A new threshold: the gate is still open and held.
        chain.set(&[gate(-20.0)]);
        let mut quiet = tone(440.0, 0.01)[..RATE / 10 * CHANNELS].to_vec();
        chain.process(&mut quiet);
        assert!(settled(&quiet) > 0.009);
        // Another effect before it: everything starts afresh, and the gate is closed.
        chain.set(&[AudioEffect::Gain { db: 0.0 }, gate(-20.0)]);
        let mut quiet = tone(440.0, 0.01)[..RATE / 10 * CHANNELS].to_vec();
        chain.process(&mut quiet);
        assert!(settled(&quiet) < 0.0005);
    }

    #[test]
    fn effects_are_saved_by_kind() {
        let json = serde_json::to_value(AudioEffect::NoiseGate {
            threshold_db: -40.0,
            attack_ms: 10.0,
            hold_ms: 200.0,
            release_ms: 150.0,
        })
        .unwrap();
        assert_eq!(json["kind"], "noiseGate");
        assert_eq!(json["thresholdDb"], -40.0);
    }
}
