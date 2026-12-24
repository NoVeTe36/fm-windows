//! Measures the real window from the inside: when rows appear and how evenly it scrolls.

use std::cell::Cell;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use fm_core::Location;
use fm_engine::ops::Request;
use gpui::{
    AnyWindowHandle, App, AsyncWindowContext, Entity, Task, UniformListScrollHandle, Window, point,
    px,
};

use crate::browser::{Browser, Services, Status};
use crate::jobs::JobList;
use crate::workspace_view::{WorkspaceView, open_view};

/// Startup work must not count as part of what is measured.
const SETTLE: Duration = Duration::from_secs(2);

/// Something that takes longer is broken.
const PATIENCE: Duration = Duration::from_secs(20);

/// What to measure. Without anything set, the window behaves as always.
#[derive(Debug, Default)]
pub struct Bench {
    /// Scroll to the end and back in this time, then quit.
    pub autoscroll: Option<Duration>,
    /// Where to write the time between frames while scrolling.
    pub frames: Option<PathBuf>,
    /// Copy the first into the second while scrolling, which goes on until that is done.
    pub copy: Option<(PathBuf, PathBuf)>,
    /// Where to write how long the folder took to open.
    pub trace: Option<PathBuf>,
    /// Trace also how long it takes to return to the folder from a second tab.
    pub switches_tab: bool,
    /// Trace also how long this file takes to show after it was made. It has to be in the
    /// folder and must not exist; it is deleted afterwards.
    pub new_file: Option<PathBuf>,
}

/// Opens the window; to trace, on the list of drives, and moves to `start` from there.
pub fn open_window(
    services: Services,
    start: Location,
    bench: Bench,
    cx: &mut App,
) -> Task<anyhow::Result<AnyWindowHandle>> {
    let traced = bench.trace.is_some().then(|| start.clone());
    let first = if traced.is_some() {
        Location::Drives
    } else {
        start
    };
    let window = open_view(services, first, cx);
    cx.spawn(async move |cx| {
        let window = window.await?;
        cx.background_executor().timer(SETTLE).await;
        window.update(cx, |workspace, window, cx| {
            let view = workspace.active_view().read(cx);
            let scroll = view.scroll.clone();
            let browser = view.browser.clone();
            let jobs = workspace.jobs().clone();
            let scroll = move |window: &mut Window, cx: &mut App| {
                let Some(length) = bench.autoscroll else {
                    return;
                };
                if let Some((from, to)) = bench.copy {
                    let items = vec![from];
                    jobs.update(cx, |jobs, cx| jobs.start(Request::Copy { items, to }, cx));
                }
                AutoScroll::start(scroll, jobs, length, bench.frames, window);
            };
            match (traced, bench.trace) {
                (Some(folder), Some(out)) => {
                    let workspace = cx.entity();
                    let list = browser.clone();
                    let next = move |mut log: String, window: &mut Window, cx: &mut App| {
                        let more = async move |cx: &mut AsyncWindowContext| {
                            if bench.switches_tab {
                                let ms = switch_tab(&workspace, cx).await?;
                                let _ = writeln!(log, "switch_tab,{ms:.3}");
                            }
                            if let Some(file) = &bench.new_file {
                                let ms = show_new_file(&list, file, cx).await?;
                                let _ = writeln!(log, "new_file,{ms:.3}");
                            }
                            write(&out, &log);
                            cx.update(scroll)
                        };
                        window
                            .spawn(cx, async move |cx| {
                                if let Err(error) = more(cx).await {
                                    eprintln!("cannot measure: {error:#}");
                                }
                            })
                            .detach();
                    };
                    trace(&browser, folder, next, window, cx);
                }
                _ => scroll(window, cx),
            }
        })?;
        Ok(window.into())
    })
}

/// Opens `folder` and logs when its first rows and all of them were on screen.
fn trace(
    browser: &Entity<Browser>,
    folder: Location,
    next: impl FnOnce(String, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut gpui::Context<WorkspaceView>,
) {
    let start = Instant::now();
    browser.update(cx, |browser, cx| browser.go(folder, cx));
    let log = Rc::new(Cell::new(String::from("event,ms\n")));
    let mut has_first = false;
    let mut next = Some(next);
    cx.observe_in(browser, window, move |_, browser, window, cx| {
        let browser = browser.read(cx);
        let is_first = !has_first && browser.len() > 0;
        let is_over = !matches!(browser.status(), Status::Loading | Status::Slow);
        has_first |= is_first;
        for (happened, event) in [(is_first, "first_row"), (is_over, "complete")] {
            if happened && next.is_some() {
                let log = Rc::clone(&log);
                after_drawing(window, move |_, _| {
                    let mut text = log.take();
                    let ms = start.elapsed().as_secs_f64() * 1000.0;
                    // Writing to a string cannot fail.
                    let _ = writeln!(text, "{event},{ms:.3}");
                    log.set(text);
                });
            }
        }
        if is_over && let Some(next) = next.take() {
            let log = Rc::clone(&log);
            after_drawing(window, move |window, cx| next(log.take(), window, cx));
        }
    })
    .detach();
}

/// Runs `then` once what has changed is on screen: GPUI calls back before it draws a frame, so
/// only the one after that is sure to come later.
fn after_drawing(window: &mut Window, then: impl FnOnce(&mut Window, &mut App) + 'static) {
    window.refresh();
    window.on_next_frame(|window, _| window.on_next_frame(then));
}

/// Draws frames until one shows what `is_there` waits for.
async fn shown(
    cx: &mut AsyncWindowContext,
    mut is_there: impl FnMut(&mut App) -> bool,
) -> anyhow::Result<()> {
    let start = Instant::now();
    loop {
        let was_there = cx.update(|_, cx| is_there(cx))?;
        let (drawn, next_frame) = async_channel::bounded(1);
        cx.update(|window, _| {
            after_drawing(window, move |_, _| {
                let _ = drawn.try_send(());
            });
        })?;
        next_frame.recv().await?;
        if was_there {
            return Ok(());
        }
        anyhow::ensure!(start.elapsed() < PATIENCE, "nothing came");
    }
}

/// How long the way back from a new tab with the same folder takes.
async fn switch_tab(
    workspace: &Entity<WorkspaceView>,
    cx: &mut AsyncWindowContext,
) -> anyhow::Result<f64> {
    workspace.update_in(cx, |workspace, window, cx| workspace.new_tab(window, cx))?;
    let is_complete = |cx: &mut App| {
        let view = workspace.read(cx).active_view().read(cx);
        let browser = view.browser.read(cx);
        !matches!(browser.status(), Status::Loading | Status::Slow)
    };
    shown(cx, is_complete).await?;
    cx.background_executor().timer(SETTLE).await;
    let start = Instant::now();
    workspace.update_in(cx, |workspace, window, cx| workspace.select(0, window, cx))?;
    shown(cx, |_| true).await?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    // Coming back reads the folder again, which is not to disturb what follows.
    cx.background_executor().timer(SETTLE).await;
    Ok(ms)
}

/// How long after `file` was made its row shows.
async fn show_new_file(
    browser: &Entity<Browser>,
    file: &Path,
    cx: &mut AsyncWindowContext,
) -> anyhow::Result<f64> {
    let count = |cx: &App| browser.read(cx).total();
    let before = cx.update(|_, cx| count(cx))?;
    let start = Instant::now();
    std::fs::File::create_new(file)?;
    let is_there = shown(cx, |cx| count(cx) > before).await;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    std::fs::remove_file(file)?;
    is_there?;
    Ok(ms)
}

fn write(out: &PathBuf, text: &str) {
    if let Err(error) = std::fs::write(out, text) {
        eprintln!("cannot write {}: {error}", out.display());
    }
}

/// Scrolls one step per frame, then writes the log and quits.
struct AutoScroll {
    scroll: UniformListScrollHandle,
    jobs: Entity<JobList>,
    started: Instant,
    length: Duration,
    last: Instant,
    log: String,
    out: Option<PathBuf>,
}

impl AutoScroll {
    fn start(
        scroll: UniformListScrollHandle,
        jobs: Entity<JobList>,
        length: Duration,
        out: Option<PathBuf>,
        window: &mut Window,
    ) {
        window.refresh();
        window.on_next_frame(move |window, cx| {
            let now = Instant::now();
            let run = Self {
                scroll,
                jobs,
                started: now,
                length,
                last: now,
                log: String::from("interval_ms\n"),
                out,
            };
            run.step(window, cx);
        });
    }

    fn step(mut self, window: &mut Window, cx: &mut App) {
        let now = Instant::now();
        let interval = now.duration_since(self.last).as_secs_f64() * 1000.0;
        if now > self.started {
            // Writing to a string cannot fail.
            let _ = writeln!(self.log, "{interval:.3}");
        }
        self.last = now;
        let progress = now.duration_since(self.started).as_secs_f64() / self.length.as_secs_f64();
        if progress >= 1.0 && self.jobs.read(cx).running() == 0 {
            if let Some(out) = &self.out {
                write(out, &self.log);
            }
            cx.quit();
            return;
        }
        let handle = self.scroll.0.borrow().base_handle.clone();
        let end = handle.max_offset().y;
        handle.set_offset(point(
            px(0.0),
            -end * there_and_back(progress.fract()) as f32,
        ));
        window.refresh();
        window.on_next_frame(|window, cx| self.step(window, cx));
    }
}

/// Where in the list to be, from 0 (top) to 1 (end), when `progress` of the time has passed.
fn there_and_back(progress: f64) -> f64 {
    1.0 - (2.0 * progress.clamp(0.0, 1.0) - 1.0).abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_goes_to_the_end_and_back() {
        assert_eq!(
            [0.0, 0.25, 0.5, 0.75, 1.0].map(there_and_back),
            [0.0, 0.5, 1.0, 0.5, 0.0]
        );
    }
}
