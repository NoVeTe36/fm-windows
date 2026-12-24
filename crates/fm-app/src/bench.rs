//! Command line options that only exist for measuring.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use fm_ui::bench::Bench;

/// Takes the measuring options out of the arguments.
pub fn split(args: Vec<OsString>) -> Result<(Vec<OsString>, Bench)> {
    let mut rest = Vec::new();
    let mut bench = Bench::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .with_context(|| format!("{} needs a value", arg.display()))
        };
        match arg.to_str() {
            Some("--autoscroll") => {
                let seconds = value()?;
                let seconds = seconds.to_str().and_then(|seconds| seconds.parse().ok());
                let seconds = seconds.context("--autoscroll needs whole seconds")?;
                bench.autoscroll = Some(Duration::from_secs(seconds));
            }
            Some("--frames") => bench.frames = Some(PathBuf::from(value()?)),
            Some("--trace") => bench.trace = Some(PathBuf::from(value()?)),
            Some("--switch-tab") => bench.switches_tab = true,
            Some("--new-file") => bench.new_file = Some(PathBuf::from(value()?)),
            Some("--copy") => {
                let from = PathBuf::from(value()?);
                bench.copy = Some((from, PathBuf::from(value()?)));
            }
            _ => rest.push(arg),
        }
    }
    anyhow::ensure!(
        bench.frames.is_none() || bench.autoscroll.is_some(),
        "--frames needs --autoscroll"
    );
    anyhow::ensure!(
        bench.copy.is_none() || bench.frames.is_some(),
        "--copy needs --frames"
    );
    anyhow::ensure!(
        bench.trace.is_some() || !(bench.switches_tab || bench.new_file.is_some()),
        "--switch-tab and --new-file need --trace"
    );
    Ok((rest, bench))
}
