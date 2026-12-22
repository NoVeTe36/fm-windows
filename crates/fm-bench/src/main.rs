//! `fm-bench watch` samples a running process; `fm-bench frames` judges a frame log.
//! Exit code: 0 for a pass, 1 for a fail, 2 when nothing could be measured.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use fm_bench::stats::{FrameReport, LONGEST_FRAME_MS};

const USAGE: &str = "usage:
  fm-bench watch --pid <PID> --seconds <N> --out <result.json>
  fm-bench frames <frames.csv> --refresh-hz <N>";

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
        ["watch", "--pid", pid, "--seconds", seconds, "--out", _] => {
            let pid = pid.parse().context("--pid is not a process id")?;
            let seconds = seconds.parse().context("--seconds is not a whole number")?;
            watch(pid, seconds, &PathBuf::from(&args[6]))?;
            Ok(true)
        }
        ["frames", _, "--refresh-hz", hz] => {
            let hz = hz.parse().context("--refresh-hz is not a number")?;
            frames(&PathBuf::from(&args[1]), hz)
        }
        _ => bail!("unknown arguments\n{USAGE}"),
    }
}

fn frames(file: &Path, refresh_hz: f64) -> Result<bool> {
    let csv =
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let report = FrameReport::from_csv(&csv, refresh_hz)
        .with_context(|| format!("cannot use {}", file.display()))?;
    println!(
        "{}: {} intervals, p50 {:.2} ms, p95 {:.2} ms, p99 {:.2} ms (limit {:.2}), longest {:.2} ms (limit {LONGEST_FRAME_MS:.0})",
        if report.passed() { "PASS" } else { "FAIL" },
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
fn watch(pid: u32, seconds: u64, out: &Path) -> Result<()> {
    use std::time::{Duration, Instant};

    use fm_bench::process::Process;
    use fm_bench::report::{SAMPLE_WINDOW, WatchReport};

    let process = Process::open(pid)?;
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut samples = Vec::new();
    while Instant::now() < end {
        samples.push(process.sample(SAMPLE_WINDOW)?);
    }
    let json = WatchReport::new(&samples)
        .context("--seconds must be at least 1")?
        .to_json();
    std::fs::write(out, &json).with_context(|| format!("cannot write {}", out.display()))?;
    print!("{json}");
    Ok(())
}

#[cfg(not(windows))]
fn watch(_pid: u32, _seconds: u64, _out: &Path) -> Result<()> {
    bail!("watch works on Windows only")
}
