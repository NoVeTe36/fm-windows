//! Throwaway: can GPUI draw a 100,000-row list within the limits of plan 1?
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod drag;
mod frames;
#[cfg(windows)]
mod input;
mod options;
mod rows;

fn main() -> anyhow::Result<()> {
    let options = options::Options::parse(std::env::args_os().skip(1))?;
    #[cfg(windows)]
    return app::run(options);
    #[cfg(not(windows))]
    anyhow::bail!("Windows only: {options:?}");
}
