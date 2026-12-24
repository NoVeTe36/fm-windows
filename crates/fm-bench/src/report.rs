//! What `watch` measured, summed up.

use std::time::Duration;

/// Time between two samples of `watch`.
pub const SAMPLE_WINDOW: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// Bytes in RAM that no other process shares: Task Manager's "Memory" column.
    pub private_working_set: u64,
    /// Percent of one core, averaged over the window.
    pub cpu_percent: f64,
    /// TCP and UDP endpoints, IPv4 and IPv6, listening ones included.
    pub sockets: u32,
    /// Files, threads, events and all else that Windows keeps open for the process.
    pub handles: u32,
    /// Bitmaps, fonts and the like.
    pub gdi_objects: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WatchReport {
    pub samples: usize,
    pub memory_median: u64,
    pub memory_max: u64,
    pub cpu_mean: f64,
    pub cpu_median: f64,
    pub cpu_max: f64,
    pub sockets_max: u32,
    pub handles_max: u32,
    pub gdi_objects_max: u32,
}

/// The most an application may use to pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Highest private working set, in units of 1024 * 1024 bytes.
    pub memory_mb: f64,
    /// Percent of one core, averaged over all samples.
    pub cpu_percent: f64,
    pub sockets: u32,
}

impl WatchReport {
    /// `None` when there is nothing to sum up.
    pub fn new(samples: &[Sample]) -> Option<Self> {
        let mut memory: Vec<u64> = samples.iter().map(|s| s.private_working_set).collect();
        let mut cpu: Vec<f64> = samples.iter().map(|s| s.cpu_percent).collect();
        memory.sort_unstable();
        cpu.sort_by(f64::total_cmp);
        let middle = samples.len().saturating_sub(1) / 2;
        Some(Self {
            samples: samples.len(),
            memory_median: *memory.get(middle)?,
            memory_max: *memory.last()?,
            cpu_mean: cpu.iter().sum::<f64>() / samples.len() as f64,
            cpu_median: *cpu.get(middle)?,
            cpu_max: *cpu.last()?,
            sockets_max: samples.iter().map(|s| s.sockets).max()?,
            handles_max: samples.iter().map(|s| s.handles).max()?,
            gdi_objects_max: samples.iter().map(|s| s.gdi_objects).max()?,
        })
    }

    pub fn is_within(&self, limits: &Limits) -> bool {
        self.memory_max as f64 <= limits.memory_mb * 1024.0 * 1024.0
            && self.cpu_mean <= limits.cpu_percent
            && self.sockets_max <= limits.sockets
    }

    pub fn to_json(&self) -> String {
        format!(
            r#"{{
  "samples": {},
  "private_working_set_median_bytes": {},
  "private_working_set_max_bytes": {},
  "cpu_mean_percent_of_one_core": {:.3},
  "cpu_median_percent_of_one_core": {:.3},
  "cpu_max_percent_of_one_core": {:.3},
  "sockets_max": {},
  "handles_max": {},
  "gdi_objects_max": {},
  "note": "Sampled every {} ms: a connection shorter than {} ms can be missed."
}}
"#,
            self.samples,
            self.memory_median,
            self.memory_max,
            self.cpu_mean,
            self.cpu_median,
            self.cpu_max,
            self.sockets_max,
            self.handles_max,
            self.gdi_objects_max,
            SAMPLE_WINDOW.as_millis(),
            SAMPLE_WINDOW.as_millis(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(private_working_set: u64, cpu_percent: f64, sockets: u32) -> Sample {
        Sample {
            private_working_set,
            cpu_percent,
            sockets,
            handles: 200,
            gdi_objects: 30,
        }
    }

    #[test]
    fn a_single_socket_in_any_sample_shows() {
        let report =
            WatchReport::new(&[sample(30, 0.0, 0), sample(10, 4.0, 1), sample(20, 2.0, 0)])
                .unwrap();
        assert_eq!(report.samples, 3);
        assert_eq!((report.memory_median, report.memory_max), (20, 30));
        assert_eq!(
            (report.cpu_mean, report.cpu_median, report.cpu_max),
            (2.0, 2.0, 4.0)
        );
        assert_eq!(report.sockets_max, 1);
    }

    #[test]
    fn each_limit_counts() {
        let report = WatchReport::new(&[sample(10 << 20, 0.0, 0), sample(50 << 20, 2.0, 1)]);
        let report = report.unwrap();
        let limits = Limits {
            memory_mb: 50.0,
            cpu_percent: 1.0,
            sockets: 1,
        };
        assert!(report.is_within(&limits));
        for exceeded in [
            Limits {
                memory_mb: 49.9,
                ..limits
            },
            Limits {
                cpu_percent: 0.9,
                ..limits
            },
            Limits {
                sockets: 0,
                ..limits
            },
        ] {
            assert!(!report.is_within(&exceeded), "{exceeded:?}");
        }
    }

    #[test]
    fn no_samples_is_no_report() {
        assert_eq!(WatchReport::new(&[]), None);
    }

    #[test]
    fn json_says_what_sampling_can_miss() {
        let json = WatchReport::new(&[sample(1024, 0.5, 0)]).unwrap().to_json();
        assert!(
            json.contains("\"private_working_set_median_bytes\": 1024"),
            "{json}"
        );
        assert!(json.contains("\"sockets_max\": 0"), "{json}");
        assert!(json.contains("\"handles_max\": 200"), "{json}");
        assert!(json.contains("\"gdi_objects_max\": 30"), "{json}");
        assert!(json.contains("shorter than 100 ms can be missed"), "{json}");
    }
}
