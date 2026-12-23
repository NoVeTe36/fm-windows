#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use std::path::PathBuf;
use std::process::{Command, Output};

fn fm_bench(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fm-bench"))
        .args(args)
        .output()
        .unwrap()
}

/// A file in the test binary's own scratch directory, removed at the end of the test.
struct TempFile(PathBuf);

impl TempFile {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("fm-bench-{}-{name}", std::process::id())))
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn frames_exit_code_is_the_verdict() {
    let file = TempFile::new("frames.csv");
    std::fs::write(&file.0, "interval_ms\n16.7\n16.7\n").unwrap();
    let steady = fm_bench(&["frames", file.path(), "--refresh-hz", "60"]);
    assert_eq!(steady.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&steady.stdout).contains("PASS"));

    std::fs::write(&file.0, "interval_ms\n16.7\n60\n").unwrap();
    let stalled = fm_bench(&["frames", file.path(), "--refresh-hz", "60"]);
    assert_eq!(stalled.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&stalled.stdout).contains("FAIL"));
}

#[test]
fn watching_a_process_that_is_gone_writes_no_result() {
    let mut child = Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
    child.wait().unwrap();
    let pid = child.id().to_string();
    let file = TempFile::new("gone.json");
    let run = fm_bench(&[
        "watch",
        "--pid",
        &pid,
        "--seconds",
        "1",
        "--out",
        file.path(),
    ]);
    assert_eq!(run.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&run.stderr).contains("is not running"));
    assert!(!file.0.exists());
}

#[test]
fn unknown_arguments_show_the_usage() {
    let run = fm_bench(&["frames"]);
    assert_eq!(run.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&run.stderr).contains("usage:"));
}

#[test]
fn watch_judges_against_limits() {
    let file = TempFile::new("limits.json");
    let own_pid = std::process::id().to_string();
    let watch = |max_mb: &str| {
        fm_bench(&[
            "watch",
            "--pid",
            &own_pid,
            "--seconds",
            "1",
            "--out",
            file.path(),
            "--max-mb",
            max_mb,
            "--max-cpu",
            "10000",
            "--max-sockets",
            "10000",
        ])
    };
    let within = watch("100000");
    assert_eq!(within.status.code(), Some(0), "{within:?}");
    let above = watch("0.001");
    assert_eq!(above.status.code(), Some(1), "{above:?}");
    assert!(String::from_utf8_lossy(&above.stdout).contains("FAIL"));
}
