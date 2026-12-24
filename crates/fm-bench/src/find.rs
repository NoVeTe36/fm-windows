//! How long finding a name in all folders below one takes, beside `dir /s` from Windows.

use std::io;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use fm_core::Filter;
use fm_engine::{FindEvent, Finder, ListError, Search};
use fm_win::WindowsSource;

use crate::list::ms;
use crate::stats::percentile;

#[derive(Debug, thiserror::Error)]
pub enum FindBenchError {
    #[error(transparent)]
    List(#[from] ListError),
    #[error("cannot run dir")]
    Dir(#[source] io::Error),
    #[error("a name for dir can only have letters, digits, spaces, '.', '-' and '_'")]
    Name,
    #[error("nothing was found, or no run was asked for")]
    NothingMeasured,
    #[error("the search ended early")]
    Incomplete,
}

/// Milliseconds of every repetition.
#[derive(Debug, Default)]
pub struct FindTimes {
    found: usize,
    /// `dir` knows nothing of letters without accents, so it can find less.
    found_by_dir: usize,
    first: Vec<f64>,
    complete: Vec<f64>,
    dir: Vec<f64>,
}

impl FindTimes {
    /// Searches everything below `folder` for `name`, in turns with `dir`.
    ///
    /// # Errors
    ///
    /// Fails when the folder cannot be read, or nothing in it has such a name.
    pub fn measure(folder: &Path, name: &str, runs: u32) -> Result<Self, FindBenchError> {
        // It becomes part of a command line.
        let is_plain = |c: char| c.is_alphanumeric() || " .-_".contains(c);
        if name.trim().is_empty() || !name.chars().all(is_plain) {
            return Err(FindBenchError::Name);
        }
        let finder = Finder::new(Arc::new(WindowsSource));
        let mut times = Self::default();
        for _ in 0..runs {
            times.find(&finder, folder, name)?;
            times.dir(folder, name)?;
        }
        if times.first.is_empty() {
            return Err(FindBenchError::NothingMeasured);
        }
        Ok(times)
    }

    fn find(&mut self, finder: &Finder, folder: &Path, name: &str) -> Result<(), FindBenchError> {
        let start = Instant::now();
        let finding = finder.start(Search {
            root: folder.to_owned(),
            filter: Filter::new(name),
            shows_hidden: true,
        });
        let mut first = None;
        let mut found = 0;
        loop {
            match finding.events.recv_blocking() {
                Ok(FindEvent::Found(more)) => {
                    first.get_or_insert_with(|| start.elapsed());
                    found += more.table().len();
                }
                Ok(FindEvent::Progress { .. } | FindEvent::Slow) => {}
                Ok(FindEvent::Done(_)) => break,
                Ok(FindEvent::Failed(error)) => return Err(error.into()),
                Err(_) => return Err(FindBenchError::Incomplete),
            }
        }
        self.complete.push(ms(start.elapsed()));
        self.first
            .push(ms(first.ok_or(FindBenchError::NothingMeasured)?));
        self.found = found;
        Ok(())
    }

    fn dir(&mut self, folder: &Path, name: &str) -> Result<(), FindBenchError> {
        let start = Instant::now();
        let answer = Command::new("cmd")
            .args(["/d", "/c", "dir", "/s", "/b", "/a"])
            // Not in the way that other programs want their arguments.
            .raw_arg(format!("\"*{name}*\""))
            .current_dir(folder)
            .stderr(Stdio::null())
            .output()
            .map_err(FindBenchError::Dir)?;
        self.dir.push(ms(start.elapsed()));
        self.found_by_dir = answer.stdout.iter().filter(|&&byte| byte == b'\n').count();
        Ok(())
    }

    pub fn to_json(&self) -> String {
        let mut json = format!(
            "{{\n  \"found\": {},\n  \"found_by_dir\": {}",
            self.found, self.found_by_dir
        );
        for (name, times) in [
            ("first_result", &self.first),
            ("complete", &self.complete),
            ("dir", &self.dir),
        ] {
            let mut times = times.clone();
            times.sort_by(f64::total_cmp);
            for (suffix, p) in [("median", 50.0), ("p95", 95.0)] {
                let value = percentile(&times, p).unwrap_or(f64::NAN);
                json.push_str(&format!(",\n  \"{name}_{suffix}_ms\": {value:.3}"));
            }
        }
        json.push_str("\n}\n");
        json
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn both_find_the_same() {
        let folder = std::env::temp_dir().join(format!("fm-bench-find-{}", std::process::id()));
        fs::create_dir_all(folder.join("a/b/c")).unwrap();
        for name in ["report 1", "a/b/Report 2", "a/b/c/my report", "a/other"] {
            fs::write(folder.join(name), "").unwrap();
        }
        let times = FindTimes::measure(&folder, "report", 2);
        let nothing = FindTimes::measure(&folder, "nothing", 1);
        fs::remove_dir_all(&folder).unwrap();
        let times = times.unwrap();
        assert_eq!((times.found, times.found_by_dir), (3, 3));
        assert_eq!((times.first.len(), times.dir.len()), (2, 2));
        assert!(matches!(nothing, Err(FindBenchError::NothingMeasured)));
        let unsafe_name = FindTimes::measure(&folder, "x\" & del y", 1);
        assert!(matches!(unsafe_name, Err(FindBenchError::Name)));
    }
}
