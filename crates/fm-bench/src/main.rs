//! `fm-bench watch` samples a running process and `fm-bench frames` reads a frame log, both
//! judged against limits. `fm-bench tree` makes a folder with many files, and
//! `fm-bench list` times reading, sorting and filtering it. `fm-bench copy` times copying many
//! files beside `robocopy`, in a folder of its own next to the result.
//! `fm-bench find` times finding a name in all folders below one, beside `dir /s`.
//! Exit code: 0 for a pass, 1 for a fail, 2 when nothing could be measured.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use fm_bench::report::Limits;
use fm_bench::stats::{FrameReport, LONGEST_FRAME_MS};
use fm_bench::tree;

const USAGE: &str = "usage:
  fm-bench watch --pid <PID> --seconds <N> --out <result.json>
                 [--max-mb <N> --max-cpu <percent of one core> --max-sockets <N>]
  fm-bench frames <frames.csv> --refresh-hz <N>
  fm-bench tree <new or empty folder> --count <N> --seed <N>
  fm-bench list <folder> --runs <N> --out <result.json>
  fm-bench find <folder> --name <text> --runs <N> --out <result.json>
  fm-bench copy --files <N> --size <bytes> --out <result.json>";

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("fm-bench: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let words: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap_or("")).collect();
    match words[..] {
        [
            "watch",
            "--pid",
            pid,
            "--seconds",
            seconds,
            "--out",
            _,
            ref limits @ ..,
        ] => {
            let pid = pid.parse().context("--pid is not a process id")?;
            let seconds = seconds.parse().context("--seconds is not a whole number")?;
            watch(
                pid,
                seconds,
                &PathBuf::from(&args[6]),
                parse_limits(limits)?,
            )
        }
        ["frames", _, "--refresh-hz", hz] => {
            let hz = hz.parse().context("--refresh-hz is not a number")?;
            frames(&PathBuf::from(&args[1]), hz)
        }
        ["tree", _, "--count", count, "--seed", seed] => {
            let count = count.parse().context("--count is not a whole number")?;
            let seed = seed.parse().context("--seed is not a whole number")?;
            tree::create(Path::new(&args[1]), count, seed)?;
            Ok(true)
        }
        ["list", _, "--runs", runs, "--out", _] => {
            let runs = runs.parse().context("--runs is not a whole number")?;
            list(Path::new(&args[1]), runs, Path::new(&args[5]))?;
            Ok(true)
        }
        ["find", _, "--name", name, "--runs", runs, "--out", _] => {
            let runs = runs.parse().context("--runs is not a whole number")?;
            find(Path::new(&args[1]), name, runs, Path::new(&args[7]))?;
            Ok(true)
        }
        ["copy", "--files", files, "--size", size, "--out", _] => {
            let files = files.parse().context("--files is not a whole number")?;
            let size = size.parse().context("--size is not a whole number")?;
            copy(files, size, Path::new(&args[6]))?;
            Ok(true)
        }
        _ => bail!("unknown arguments\n{USAGE}"),
    }
}

fn parse_limits(words: &[&str]) -> Result<Option<Limits>> {
    match words {
        [] => Ok(None),
        ["--max-mb", mb, "--max-cpu", cpu, "--max-sockets", sockets] => Ok(Some(Limits {
            memory_mb: mb.parse().context("--max-mb is not a number")?,
            cpu_percent: cpu.parse().context("--max-cpu is not a number")?,
            sockets: sockets
                .parse()
                .context("--max-sockets is not a whole number")?,
        })),
        _ => bail!("unknown arguments\n{USAGE}"),
    }
}

fn verdict(passed: bool) -> &'static str {
    if passed { "PASS" } else { "FAIL" }
}

fn frames(file: &Path, refresh_hz: f64) -> Result<bool> {
    let csv =
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let report = FrameReport::from_csv(&csv, refresh_hz)
        .with_context(|| format!("cannot use {}", file.display()))?;
    println!(
        "{}: {} intervals, p50 {:.2} ms, p95 {:.2} ms, p99 {:.2} ms (limit {:.2}), longest {:.2} ms (limit {LONGEST_FRAME_MS:.0})",
        verdict(report.passed()),
        report.count,
        report.p50,
        report.p95,
        report.p99,
        report.limit_p99,
        report.max,
    );
    Ok(report.passed())
}

#[cfg(windows)]
fn watch(pid: u32, seconds: u64, out: &Path, limits: Option<Limits>) -> Result<bool> {
    use std::time::{Duration, Instant};

    use fm_bench::process::Process;
    use fm_bench::report::{SAMPLE_WINDOW, WatchReport};

    let process = Process::open(pid)?;
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut samples = Vec::new();
    while Instant::now() < end {
        samples.push(process.sample(SAMPLE_WINDOW)?);
    }
    let report = WatchReport::new(&samples).context("--seconds must be at least 1")?;
    let json = report.to_json();
    std::fs::write(out, &json).with_context(|| format!("cannot write {}", out.display()))?;
    print!("{json}");
    let Some(limits) = limits else {
        return Ok(true);
    };
    let passed = report.is_within(&limits);
    println!(
        "{}: limits {} MB, {} % CPU on average, {} sockets",
        verdict(passed),
        limits.memory_mb,
        limits.cpu_percent,
        limits.sockets
    );
    Ok(passed)
}

#[cfg(windows)]
fn list(folder: &Path, runs: u32, out: &Path) -> Result<()> {
    // The listing takes paths literally, so slashes and relative parts end here.
    let folder = std::path::absolute(folder)
        .with_context(|| format!("cannot resolve {}", folder.display()))?;
    let json = fm_bench::list::ListTimes::measure(&folder, runs)
        .with_context(|| format!("cannot measure {}", folder.display()))?
        .to_json();
    std::fs::write(out, &json).with_context(|| format!("cannot write {}", out.display()))?;
    print!("{json}");
    Ok(())
}

#[cfg(windows)]
fn find(folder: &Path, name: &str, runs: u32, out: &Path) -> Result<()> {
    let folder = std::path::absolute(folder)
        .with_context(|| format!("cannot resolve {}", folder.display()))?;
    let json = fm_bench::find::FindTimes::measure(&folder, name, runs)
        .with_context(|| format!("cannot measure {}", folder.display()))?
        .to_json();
    std::fs::write(out, &json).with_context(|| format!("cannot write {}", out.display()))?;
    print!("{json}");
    Ok(())
}

#[cfg(windows)]
fn copy(files: u32, size: usize, out: &Path) -> Result<()> {
    let out =
        std::path::absolute(out).with_context(|| format!("cannot resolve {}", out.display()))?;
    let work = out.with_extension("work");
    let json = fm_bench::copy::CopyTimes::measure(&work, files, size)
        .context("cannot measure copying")?
        .to_json();
    std::fs::write(&out, &json).with_context(|| format!("cannot write {}", out.display()))?;
    print!("{json}");
    Ok(())
}

#[cfg(not(windows))]
fn copy(_files: u32, _size: usize, _out: &Path) -> Result<()> {
    bail!("copy works on Windows only")
}

#[cfg(not(windows))]
fn find(_folder: &Path, _name: &str, _runs: u32, _out: &Path) -> Result<()> {
    bail!("find works on Windows only")
}

#[cfg(not(windows))]
fn list(_folder: &Path, _runs: u32, _out: &Path) -> Result<()> {
    bail!("list works on Windows only")
}

#[cfg(not(windows))]
fn watch(_pid: u32, _seconds: u64, _out: &Path, _limits: Option<Limits>) -> Result<bool> {
    bail!("watch works on Windows only")
}
