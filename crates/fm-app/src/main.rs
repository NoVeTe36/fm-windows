//! The application: puts the window and Windows together.
#![windows_subsystem = "windows"]

#[cfg(feature = "bench")]
mod bench;
mod start;

use std::cell::Cell;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context, Result};
use fm_engine::ops::Jobs;
use fm_engine::{Finder, Lister, Watcher, ui_thread};
use fm_ui::Services;
use fm_win::{
    DECODE_PICTURE, LocalDates, ShellIcons, ShellOpener, ShellRecycleBin, WindowsClipboard,
    WindowsCollation, WindowsDisk, WindowsPlaces, WindowsPreview, WindowsSource, WindowsWatch,
    decode_picture, show_error,
};

fn main() -> ExitCode {
    // This program starts itself once more for each picture. Then it does only that.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == DECODE_PICTURE)
    {
        return decode_picture();
    }
    ui_thread::mark();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // There is no console to write to.
            show_error("fm", &format!("{error:#}"));
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(feature = "bench")]
    let (args, bench) = bench::split(args)?;
    let start = start::location(&args, std::env::home_dir())?;
    let program = std::env::current_exe().context("Không biết app nằm ở đâu")?;
    let services = Services {
        lister: Lister::new(Arc::new(WindowsSource)),
        finder: Finder::new(Arc::new(WindowsSource)),
        watcher: Watcher::new(Arc::new(WindowsWatch)),
        names: Arc::new(WindowsCollation),
        opener: Arc::new(ShellOpener),
        dates: Arc::new(LocalDates),
        icons: Arc::new(ShellIcons),
        jobs: Jobs::new(Arc::new(WindowsDisk), Arc::new(ShellRecycleBin)),
        clipboard: Arc::new(WindowsClipboard),
        places: Arc::new(WindowsPlaces),
        previews: Arc::new(WindowsPreview::new(program)),
    };

    let failure = Rc::new(Cell::new(None));
    let failed = Rc::clone(&failure);
    gpui_platform::application().run(move |cx| {
        #[cfg(feature = "bench")]
        let window = fm_ui::bench::open_window(services, start, bench, cx);
        #[cfg(not(feature = "bench"))]
        let window = fm_ui::open_window(services, start, cx);
        cx.spawn(async move |cx| match window.await {
            Ok(_) => cx.update(|cx| cx.activate(true)),
            Err(error) => {
                failed.set(Some(error));
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    match failure.take() {
        Some(error) => Err(error).context("Không mở được cửa sổ"),
        None => Ok(()),
    }
}
