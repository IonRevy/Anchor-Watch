//! The host's audio tracks mixed into one, [`MixBus`]: the one audio track an output to a
//! server sends (RTMP and SRT from the Studio; WHIP takes the same mix). The tracks
//! themselves live in the app's pipelines.

pub mod effects;
pub mod plugin;

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Interleaved stereo at 48 kHz, as every track carries.
pub const CHANNELS: usize = 2;
pub const RATE: usize = 48_000;
/// Sound a track holds before it joins the mix: 40 ms, so the mix can be taken on its
/// own clock while capture delivers in 10 ms packets, without running short.
const PRIME_FRAMES: usize = RATE / 25;
/// The most a track holds: 200 ms. Beyond that (a capture clock running fast) the oldest
/// sound goes, so the mix never falls behind.
const MAX_FRAMES: usize = RATE / 5;

/// The host's tracks mixed into one. Tracks put in their sound as it is captured (after
/// their level, while sent); an output takes the mix 20 ms at a time on its own clock.
/// While nobody takes, nothing is kept.
#[derive(Default)]
pub struct MixBus {
    active: AtomicBool,
    tracks: Mutex<HashMap<i64, Track>>,
}

#[derive(Default)]
struct Track {
    samples: VecDeque<f32>,
    /// Holds enough to join the mix; cleared when it runs dry, so it fills up again first.
    primed: bool,
}

impl MixBus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts keeping sound for the mix, or stops and forgets it.
    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Relaxed);
        if !active {
            self.tracks.lock().unwrap().clear();
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    /// A track's sound, interleaved stereo. Nothing happens unless the bus is active.
    pub fn push(&self, track: i64, samples: &[f32]) {
        if !self.is_active() {
            return;
        }
        let mut tracks = self.tracks.lock().unwrap();
        let t = tracks.entry(track).or_default();
        t.samples.extend(samples);
        let excess = t.samples.len().saturating_sub(MAX_FRAMES * CHANNELS);
        t.samples.drain(..excess);
        if t.samples.len() >= PRIME_FRAMES * CHANNELS {
            t.primed = true;
        }
    }

    /// A track that went away (removed, or switched off).
    pub fn remove(&self, track: i64) {
        self.tracks.lock().unwrap().remove(&track);
    }

    /// `frames` stereo frames of the mix: each primed track's oldest sound, summed and
    /// kept within -1..1. A track short of sound gives what it has and fills up again
    /// before it joins once more; silence where nothing plays.
    pub fn take(&self, frames: usize) -> Vec<f32> {
        let mut mix = vec![0.0f32; frames * CHANNELS];
        let mut tracks = self.tracks.lock().unwrap();
        for t in tracks.values_mut().filter(|t| t.primed) {
            let n = t.samples.len().min(mix.len());
            for (m, s) in mix.iter_mut().zip(t.samples.drain(..n)) {
                *m += s;
            }
            if t.samples.is_empty() {
                t.primed = false;
            }
        }
        for m in &mut mix {
            *m = m.clamp(-1.0, 1.0);
        }
        mix
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKET: usize = 480; // 10 ms of stereo frames

    fn packet(value: f32) -> Vec<f32> {
        vec![value; PACKET * CHANNELS]
    }

    #[test]
    fn tracks_are_summed_once_they_hold_enough() {
        let bus = MixBus::new();
        bus.set_active(true);
        // 30 ms of one track: not enough to join yet.
        for _ in 0..3 {
            bus.push(1, &packet(0.25));
        }
        assert!(bus.take(960).iter().all(|&s| s == 0.0));
        bus.push(1, &packet(0.25));
        for _ in 0..4 {
            bus.push(2, &packet(0.5));
        }
        let mix = bus.take(960);
        assert!(mix.iter().all(|&s| (s - 0.75).abs() < 1e-6), "{}", mix[0]);
    }

    #[test]
    fn the_mix_stays_within_full_scale_and_inactive_buses_keep_nothing() {
        let bus = MixBus::new();
        for _ in 0..4 {
            bus.push(1, &packet(0.9));
        }
        assert!(
            bus.tracks.lock().unwrap().is_empty(),
            "inactive: nothing kept"
        );
        bus.set_active(true);
        for _ in 0..4 {
            bus.push(1, &packet(0.9));
            bus.push(2, &packet(0.9));
        }
        assert!(bus.take(960).iter().all(|&s| s == 1.0));
        bus.set_active(false);
        assert!(bus.tracks.lock().unwrap().is_empty());
    }

    #[test]
    fn a_track_that_runs_dry_fills_up_again_and_a_fast_one_is_trimmed() {
        let bus = MixBus::new();
        bus.set_active(true);
        for _ in 0..4 {
            bus.push(1, &packet(0.5));
        }
        // 40 ms held; take 60 ms: 40 ms of sound, then silence, and it is no longer in.
        let mix = bus.take(PACKET * 6);
        assert!(mix[..PACKET * 4 * CHANNELS].iter().all(|&s| s == 0.5));
        assert!(mix[PACKET * 4 * CHANNELS..].iter().all(|&s| s == 0.0));
        bus.push(1, &packet(0.5));
        assert!(
            bus.take(PACKET).iter().all(|&s| s == 0.0),
            "fills up again first"
        );
        // Far more than 200 ms: only the newest 200 ms is kept.
        for _ in 0..50 {
            bus.push(3, &packet(0.1));
        }
        assert_eq!(
            bus.tracks.lock().unwrap()[&3].samples.len(),
            MAX_FRAMES * CHANNELS
        );
        bus.remove(3);
        assert!(!bus.tracks.lock().unwrap().contains_key(&3));
    }
}
