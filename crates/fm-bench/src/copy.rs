//! How long copying many files takes, beside `robocopy` from Windows.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Instant;

use fm_engine::ops::{Answer, Ask, Control, Question, Reply, Request, run};
use fm_win::{ShellRecycleBin, WindowsDisk};

use crate::list::ms;
use crate::stats::percentile;
use crate::tree::{names, next_random};

/// Files in one folder of the tree.
const IN_FOLDER: u32 = 1000;

/// How often each program copies the tree.
const RUNS: u32 = 10;

const SEED: u64 = 4;

#[derive(Debug, thiserror::Error)]
pub enum CopyBenchError {
    #[error("{0} is there already, so nothing was written")]
    Exists(PathBuf),
    #[error("cannot use {path}")]
    Io { path: PathBuf, source: io::Error },
    #[error("the copy is not complete: {0}")]
    Incomplete(String),
}

/// Milliseconds of every repetition.
#[derive(Debug)]
pub struct CopyTimes {
    files: u32,
    size: usize,
    ours: Vec<f64>,
    robocopy: Vec<f64>,
}

/// The folder for the measured files, which disappears afterwards whatever happens.
struct WorkFolder(PathBuf);

impl WorkFolder {
    fn new(path: &Path) -> Result<Self, CopyBenchError> {
        match fs::create_dir(path) {
            Ok(()) => Ok(Self(path.to_owned())),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                Err(CopyBenchError::Exists(path.to_owned()))
            }
            Err(error) => Err(io_error(path)(error)),
        }
    }
}

impl Drop for WorkFolder {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("cannot remove {}: {error}", self.0.display());
        }
    }
}

fn io_error(path: &Path) -> impl Fn(io::Error) -> CopyBenchError {
    let path = path.to_owned();
    move |source| CopyBenchError::Io {
        path: path.clone(),
        source,
    }
}

impl CopyTimes {
    /// Makes `files` files of `size` bytes in the new folder `work`, copies them there with
    /// the engine and with `robocopy` in turns, and removes the folder.
    ///
    /// # Errors
    ///
    /// Fails when `work` exists or a copy is not complete.
    pub fn measure(work: &Path, files: u32, size: usize) -> Result<Self, CopyBenchError> {
        let work = WorkFolder::new(work)?;
        let source = work.0.join("source");
        create(&source, files, size).map_err(io_error(&source))?;
        let mut times = Self {
            files,
            size,
            ours: Vec::new(),
            robocopy: Vec::new(),
        };
        for round in 0..RUNS {
            // In turns, so that both meet the same state of the drive.
            for is_ours in [round % 2 == 0, round % 2 != 0] {
                let target = work.0.join("target");
                fs::create_dir(&target).map_err(io_error(&target))?;
                let start = Instant::now();
                if is_ours {
                    copy(&source, &target)?;
                } else {
                    robocopy(&source, &target.join("source"))?;
                }
                let took = ms(start.elapsed());
                let copied = count(&target).map_err(io_error(&target))?;
                if copied != files {
                    return Err(CopyBenchError::Incomplete(format!(
                        "{copied} of {files} files"
                    )));
                }
                fs::remove_dir_all(&target).map_err(io_error(&target))?;
                let times = if is_ours {
                    &mut times.ours
                } else {
                    &mut times.robocopy
                };
                times.push(took);
            }
        }
        Ok(times)
    }

    pub fn to_json(&self) -> String {
        let mut json = format!(
            "{{\n  \"files\": {},\n  \"size\": {},\n  \"runs\": {RUNS}",
            self.files, self.size
        );
        let mut medians = Vec::new();
        for (name, times) in [("fm", &self.ours), ("robocopy", &self.robocopy)] {
            let mut times = times.clone();
            times.sort_by(f64::total_cmp);
            for (suffix, p) in [("median", 50.0), ("p95", 95.0)] {
                let value = percentile(&times, p).unwrap_or(f64::NAN);
                json.push_str(&format!(",\n  \"{name}_{suffix}_ms\": {value:.1}"));
                if p == 50.0 {
                    medians.push(value);
                }
            }
        }
        let ratio = medians[0] / medians[1];
        json.push_str(&format!(",\n  \"fm_to_robocopy\": {ratio:.2}\n}}\n"));
        json
    }
}

fn create(folder: &Path, files: u32, size: usize) -> io::Result<()> {
    let mut state = SEED;
    let mut content = Vec::with_capacity(size + 8);
    while content.len() < size {
        content.extend(next_random(&mut state).to_le_bytes());
    }
    content.truncate(size);
    let names: Vec<_> = names(files, SEED).collect();
    for (ix, names) in names.chunks(IN_FOLDER as usize).enumerate() {
        let folder = folder.join(format!("thư mục {ix}"));
        fs::create_dir_all(&folder)?;
        thread::scope(|scope| {
            let workers: Vec<_> = names
                .chunks(names.len().div_ceil(4))
                .map(|names| {
                    scope.spawn(|| {
                        names
                            .iter()
                            .try_for_each(|name| fs::write(folder.join(name), &content))
                    })
                })
                .collect();
            workers.into_iter().try_for_each(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("a writer stopped")))
            })
        })?;
    }
    Ok(())
}

/// Nothing here gives reason to ask. Whatever it is, it ends the measurement.
struct Nobody;

impl Ask for Nobody {
    fn ask(&self, _: Question) -> Answer {
        Answer {
            reply: Reply::Cancel,
            for_all: false,
        }
    }
}

/// Copies the folder `source` into `target` with the engine.
///
/// # Errors
///
/// Fails when anything was not copied.
pub fn copy(source: &Path, target: &Path) -> Result<(), CopyBenchError> {
    let request = Request::Copy {
        items: vec![source.to_owned()],
        to: target.to_owned(),
    };
    let control = Control::default();
    let summary = run(&request, &WindowsDisk, &ShellRecycleBin, &Nobody, &control);
    if summary.failed.is_empty() && !summary.is_cancelled {
        Ok(())
    } else {
        Err(CopyBenchError::Incomplete(format!("{summary:?}")))
    }
}

/// Copies what is in `source` into `target` with `robocopy` as people use it.
fn robocopy(source: &Path, target: &Path) -> Result<(), CopyBenchError> {
    let output = Command::new("robocopy")
        .args([source, target])
        .args([
            "/E", "/MT:16", "/R:0", "/NFL", "/NDL", "/NJH", "/NJS", "/NP",
        ])
        .output()
        .map_err(io_error(Path::new("robocopy")))?;
    // Below 8 says only what was copied.
    if output.status.code().is_some_and(|code| code < 8) {
        Ok(())
    } else {
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        Err(CopyBenchError::Incomplete(said))
    }
}

fn count(folder: &Path) -> io::Result<u32> {
    let mut files = 0;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        files += if entry.file_type()?.is_dir() {
            count(&entry.path())?
        } else {
            1
        };
    }
    Ok(files)
}
