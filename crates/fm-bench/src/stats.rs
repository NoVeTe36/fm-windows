//! Percentiles and the frame-interval verdict.

/// No gap between two frames may be longer than this, whatever the refresh rate.
pub const LONGEST_FRAME_MS: f64 = 50.0;

/// The `p`th percentile of an ascending slice by the nearest-rank method: always a measured value.
pub fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    let rank = (p / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted.get(rank.max(1) - 1).copied()
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("the first line is not `interval_ms`")]
    NoHeader,
    #[error("the file holds no frame intervals")]
    Empty,
    #[error("line {line} is not a frame interval: {text:?}")]
    NotANumber { line: usize, text: String },
    #[error("{0} Hz is not a refresh rate")]
    RefreshRate(f64),
}

/// Frame intervals in milliseconds, judged against the display's refresh rate.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameReport {
    pub count: usize,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
    /// One and a half refresh periods: a frame above it missed a refresh.
    pub limit_p99: f64,
}

impl FrameReport {
    /// Reads a CSV with one `interval_ms` column.
    pub fn from_csv(csv: &str, refresh_hz: f64) -> Result<Self, FrameError> {
        if !refresh_hz.is_finite() || refresh_hz <= 0.0 {
            return Err(FrameError::RefreshRate(refresh_hz));
        }
        if csv.lines().next().map(str::trim) != Some("interval_ms") {
            return Err(FrameError::NoHeader);
        }
        let mut intervals = csv
            .lines()
            .enumerate()
            .skip(1)
            .filter(|(_, text)| !text.trim().is_empty())
            .map(|(index, text)| match text.trim().parse::<f64>() {
                Ok(ms) if ms.is_finite() && ms >= 0.0 => Ok(ms),
                _ => Err(FrameError::NotANumber {
                    line: index + 1,
                    text: text.to_owned(),
                }),
            })
            .collect::<Result<Vec<_>, _>>()?;
        intervals.sort_by(f64::total_cmp);

        let at = |p| percentile(&intervals, p).ok_or(FrameError::Empty);
        Ok(Self {
            count: intervals.len(),
            p50: at(50.0)?,
            p95: at(95.0)?,
            p99: at(99.0)?,
            max: at(100.0)?,
            limit_p99: 1.5 * 1000.0 / refresh_hz,
        })
    }

    pub fn passed(&self) -> bool {
        self.p99 <= self.limit_p99 && self.max <= LONGEST_FRAME_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_uses_nearest_rank() {
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 50.0), Some(2.0));
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 99.0), Some(4.0));
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 0.0), Some(1.0));
        assert_eq!(percentile(&[], 99.0), None);
    }

    #[test]
    fn steady_frames_pass_at_their_refresh_rate() {
        let report = FrameReport::from_csv("interval_ms\n16.6\n16.7\n16.8\n", 60.0).unwrap();
        assert_eq!((report.count, report.p50, report.max), (3, 16.7, 16.8));
        assert_eq!(report.limit_p99, 25.0);
        assert!(report.passed());
    }

    #[test]
    fn one_long_stall_fails_even_when_p99_is_fine() {
        let mut csv = String::from("interval_ms\n");
        csv.push_str(&"16.7\n".repeat(999));
        csv.push_str("50.1\n");
        let report = FrameReport::from_csv(&csv, 60.0).unwrap();
        assert_eq!(report.p99, 16.7);
        assert!(!report.passed());
    }

    #[test]
    fn frequent_slow_frames_fail_on_p99() {
        let report = FrameReport::from_csv("interval_ms\n16.7\n30.0\n", 60.0).unwrap();
        assert!(!report.passed());
    }

    #[test]
    fn a_file_without_the_header_is_refused() {
        // Its first interval would be lost without a word.
        for csv in ["", "16.7\n60\n", "time_ms\n16.7\n"] {
            assert!(
                matches!(FrameReport::from_csv(csv, 60.0), Err(FrameError::NoHeader)),
                "{csv:?}"
            );
        }
    }

    #[test]
    fn bad_input_is_an_error_not_a_zero() {
        assert!(matches!(
            FrameReport::from_csv("interval_ms\n", 60.0),
            Err(FrameError::Empty)
        ));
        assert!(matches!(
            FrameReport::from_csv("interval_ms\n16.7\nabc\n", 60.0),
            Err(FrameError::NotANumber { line: 3, .. })
        ));
        assert!(matches!(
            FrameReport::from_csv("interval_ms\nNaN\n", 60.0),
            Err(FrameError::NotANumber { line: 2, .. })
        ));
        assert!(matches!(
            FrameReport::from_csv("interval_ms\n16.7\n", 0.0),
            Err(FrameError::RefreshRate(_))
        ));
    }
}
