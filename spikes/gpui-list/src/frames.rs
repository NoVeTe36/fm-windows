//! Records the time between frames, in the format `fm-bench frames` reads.

use std::fmt::Write;
use std::time::Instant;

#[derive(Default)]
pub struct FrameLog {
    last: Option<Instant>,
    intervals_ms: Vec<f64>,
}

impl FrameLog {
    pub fn tick(&mut self, now: Instant) {
        if let Some(last) = self.last.replace(now) {
            self.intervals_ms
                .push(now.duration_since(last).as_secs_f64() * 1000.0);
        }
    }

    pub fn to_csv(&self) -> String {
        let mut csv = String::from("interval_ms\n");
        for ms in &self.intervals_ms {
            let _ = writeln!(csv, "{ms:.3}");
        }
        csv
    }
}

/// Where in the list to be, from 0 (top) to 1 (end), when `progress` of the time has passed.
pub fn there_and_back(progress: f64) -> f64 {
    1.0 - (2.0 * progress.clamp(0.0, 1.0) - 1.0).abs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn writes_one_interval_between_each_pair_of_frames() {
        let start = Instant::now();
        let mut log = FrameLog::default();
        for ms in [0, 16, 48] {
            log.tick(start + Duration::from_millis(ms));
        }
        assert_eq!(log.to_csv(), "interval_ms\n16.000\n32.000\n");
    }

    #[test]
    fn scroll_goes_to_the_end_and_back() {
        assert_eq!(
            [0.0, 0.25, 0.5, 0.75, 1.0].map(there_and_back),
            [0.0, 0.5, 1.0, 0.5, 0.0]
        );
    }
}
