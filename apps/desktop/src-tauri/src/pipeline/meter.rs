//! Audio level metering: peak and RMS over fixed windows, in dBFS.

use serde::Serialize;

/// Quietest level reported; anything below reads as silence.
pub const FLOOR_DB: f32 = -100.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Level {
    pub peak_db: f32,
    pub rms_db: f32,
    /// The left and the right channel's peak (the same twice for one channel).
    pub sides_db: [f32; 2],
}

fn db(amplitude: f32) -> f32 {
    if amplitude <= 1e-5 {
        FLOOR_DB
    } else {
        (20.0 * amplitude.log10()).max(FLOOR_DB)
    }
}

/// Accumulates interleaved samples and yields one [`Level`] per `window` frames.
pub struct LevelWindow {
    channels: usize,
    window: usize,
    frames: usize,
    peak: f32,
    sides: [f32; 2],
    sum_squares: f64,
}

impl LevelWindow {
    pub fn new(channels: usize, window: usize) -> Self {
        Self {
            channels,
            window,
            frames: 0,
            peak: 0.0,
            sides: [0.0; 2],
            sum_squares: 0.0,
        }
    }

    pub fn push(&mut self, samples: &[f32]) -> Vec<Level> {
        let mut out = Vec::new();
        for frame in samples.chunks_exact(self.channels) {
            for (i, &s) in frame.iter().enumerate() {
                self.peak = self.peak.max(s.abs());
                if i < 2 {
                    self.sides[i] = self.sides[i].max(s.abs());
                }
                self.sum_squares += s as f64 * s as f64;
            }
            self.frames += 1;
            if self.frames == self.window {
                let rms = (self.sum_squares / (self.window * self.channels) as f64).sqrt() as f32;
                let right = if self.channels > 1 { self.sides[1] } else { self.sides[0] };
                out.push(Level {
                    peak_db: db(self.peak),
                    rms_db: db(rms),
                    sides_db: [db(self.sides[0]), db(right)],
                });
                self.frames = 0;
                self.peak = 0.0;
                self.sides = [0.0; 2];
                self.sum_squares = 0.0;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_scale_square_wave() {
        let mut w = LevelWindow::new(2, 4);
        let levels = w.push(&[1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0]);
        assert_eq!(levels.len(), 1);
        assert!(levels[0].peak_db.abs() < 1e-4 && levels[0].rms_db.abs() < 1e-4);
    }

    #[test]
    fn silence_reads_as_floor() {
        let mut w = LevelWindow::new(2, 2);
        assert_eq!(
            w.push(&[0.0; 4]),
            vec![Level {
                peak_db: FLOOR_DB,
                rms_db: FLOOR_DB,
                sides_db: [FLOOR_DB; 2],
            }]
        );
    }

    #[test]
    fn windows_span_pushes() {
        let mut w = LevelWindow::new(1, 3);
        assert!(w.push(&[0.5, 0.5]).is_empty());
        let levels = w.push(&[0.5, 0.1]);
        assert_eq!(levels.len(), 1);
        assert!((levels[0].peak_db - -6.0206).abs() < 0.01);
    }

    #[test]
    fn each_side_has_its_own_peak() {
        let mut w = LevelWindow::new(2, 2);
        let levels = w.push(&[1.0, 0.0, 0.5, 0.0]);
        assert!(levels[0].sides_db[0].abs() < 1e-4 && levels[0].sides_db[1] == FLOOR_DB);
    }
}
