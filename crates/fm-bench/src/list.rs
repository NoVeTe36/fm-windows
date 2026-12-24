//! How long the parts of showing a folder take, without a window.

use std::ops::ControlFlow;
use std::path::Path;
use std::time::{Duration, Instant};

use fm_core::{EntryTable, Filter, Location, Sort, TableFull, sorted, visible};
use fm_engine::{DirSource, ListError};
use fm_win::{WindowsCollation, WindowsSource};

use crate::stats::percentile;

/// Typed letter by letter; each letter filters the whole list again.
const TYPED: &str = "báo cáo";

#[derive(Debug, thiserror::Error)]
pub enum ListBenchError {
    #[error(transparent)]
    List(#[from] ListError),
    #[error(transparent)]
    TableFull(#[from] TableFull),
    #[error("the folder is empty or no run was asked for")]
    NothingMeasured,
}

/// Milliseconds of every repetition.
#[derive(Debug, Default)]
pub struct ListTimes {
    entries: usize,
    first_batch: Vec<f64>,
    complete: Vec<f64>,
    sort_by_name: Vec<f64>,
    filter_per_key: Vec<f64>,
}

impl ListTimes {
    /// Lists, sorts and filters `folder` as often as asked.
    ///
    /// # Errors
    ///
    /// Fails when the folder cannot be read or there is nothing in it to measure.
    pub fn measure(folder: &Path, runs: u32) -> Result<Self, ListBenchError> {
        let folder = Location::Folder(folder.to_owned());
        let mut times = Self::default();
        for _ in 0..runs {
            times.run(&folder)?;
        }
        if times.first_batch.is_empty() {
            return Err(ListBenchError::NothingMeasured);
        }
        Ok(times)
    }

    fn run(&mut self, folder: &Location) -> Result<(), ListBenchError> {
        let mut table = EntryTable::default();
        let mut first = None;
        let mut full = Ok(());
        let start = Instant::now();
        WindowsSource.list(folder, &mut |batch| {
            first.get_or_insert_with(|| start.elapsed());
            full = table.append(&batch);
            if full.is_err() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })?;
        full?;
        let complete = start.elapsed();
        let Some(first) = first else {
            return Err(ListBenchError::NothingMeasured);
        };
        self.entries = table.len();
        self.first_batch.push(ms(first));
        self.complete.push(ms(complete));

        let never = || false;
        let start = Instant::now();
        let order = sorted(&table, Sort::default(), &WindowsCollation, &never).unwrap_or_default();
        self.sort_by_name.push(ms(start.elapsed()));

        for (at, letter) in TYPED.char_indices() {
            let start = Instant::now();
            let filter = Filter::new(&TYPED[..at + letter.len_utf8()]);
            let shown = visible(&table, &order, &filter, false, &never);
            self.filter_per_key.push(ms(start.elapsed()));
            drop(shown);
        }
        Ok(())
    }

    pub fn to_json(&self) -> String {
        let measures = [
            ("first_batch", &self.first_batch),
            ("complete", &self.complete),
            ("sort_by_name", &self.sort_by_name),
            ("filter_per_key", &self.filter_per_key),
        ];
        let mut json = format!("{{\n  \"entries\": {}", self.entries);
        for (name, times) in measures {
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

pub(crate) fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}
