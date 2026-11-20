use std::time::Duration;

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// 100 ns ticks per second, the unit used by Media Foundation and WinRT `TimeSpan`.
pub const TICKS_PER_SEC: i64 = 10_000_000;

/// Performance-counter clock in 100 ns ticks.
///
/// This is the same timebase as `Direct3D11CaptureFrame::SystemRelativeTime`, so a
/// frame's composition time and our own timestamps can be subtracted directly.
#[derive(Clone, Copy)]
pub struct Clock {
    freq: i64,
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock {
    pub fn new() -> Self {
        let mut freq = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut freq);
        }
        Self { freq: freq.max(1) }
    }

    pub fn now(&self) -> i64 {
        let mut counter = 0i64;
        unsafe {
            let _ = QueryPerformanceCounter(&mut counter);
        }
        (counter as i128 * TICKS_PER_SEC as i128 / self.freq as i128) as i64
    }
}

pub fn ticks_to_duration(ticks: i64) -> Duration {
    Duration::from_nanos(ticks.max(0) as u64 * 100)
}
