//! `[--autoscroll <seconds>] [--frames <file.csv>]`, the same for both list programs.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Default, PartialEq)]
pub struct Options {
    pub autoscroll: Option<Duration>,
    pub frames: Option<PathBuf>,
}

impl Options {
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> anyhow::Result<Self> {
        let mut options = Self::default();
        let mut args = args.into_iter();
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("{} needs a value", flag.display()))
            };
            match flag.to_str() {
                Some("--autoscroll") => {
                    let seconds = value()?.to_string_lossy().parse()?;
                    options.autoscroll = Some(Duration::from_secs(seconds));
                }
                Some("--frames") => options.frames = Some(value()?.into()),
                _ => anyhow::bail!("unknown argument {}", flag.display()),
            }
        }
        Ok(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_options_and_rejects_others() {
        let parse = |args: &[&str]| Options::parse(args.iter().map(OsString::from));
        assert_eq!(
            parse(&["--autoscroll", "20", "--frames", "a.csv"]).unwrap(),
            Options {
                autoscroll: Some(Duration::from_secs(20)),
                frames: Some("a.csv".into())
            }
        );
        assert!(parse(&["--frames"]).is_err());
        assert!(parse(&["--nope"]).is_err());
    }
}
