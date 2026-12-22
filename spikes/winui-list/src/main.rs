//! Throwaway: the same list as `gpui-list`, drawn by Microsoft's experimental `windows-ui`.
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
mod app;
#[path = "../../gpui-list/src/frames.rs"]
mod frames;
#[path = "../../gpui-list/src/options.rs"]
mod options;
#[path = "../../gpui-list/src/rows.rs"]
mod rows;

fn main() -> anyhow::Result<()> {
    let options = options::Options::parse(std::env::args_os().skip(1))?;
    #[cfg(windows)]
    return app::run(options);
    #[cfg(not(windows))]
    anyhow::bail!("Windows only: {options:?}");
}
