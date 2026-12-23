//! Measures the real window from the inside: when rows appear and how evenly it scrolls.

use std::cell::Cell;
use std::fmt::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use fm_core::Location;
use gpui::{AnyWindowHandle, App, Entity, Task, UniformListScrollHandle, Window, point, px};

use crate::browser::{Browser, Services, Status};
use crate::workspace_view::{WorkspaceView, open_view};

/// Startup work must not count as part of what is measured.
const SETTLE: Duration = Duration::from_secs(2);

/// What to measure. Without anything set, the window behaves as always.
#[derive(Debug, Default)]
pub struct Bench {
    /// Scroll to the end and back in this time, then quit.
    pub autoscroll: Option<Duration>,
    /// Where to write the time between frames while scrolling.
    pub frames: Option<PathBuf>,
    /// Where to write how long the folder took to open.
    pub trace: Option<PathBuf>,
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
            let next = move |window: &mut Window, _: &mut App| {
                if let Some(length) = bench.autoscroll {
                    AutoScroll::start(scroll, length, bench.frames, window);
                }
            };
            match (traced, bench.trace) {
                (Some(folder), Some(out)) => {
                    trace(&browser, folder, out, next, window, cx);
                }
                _ => next(window, cx),
            }
        })?;
        Ok(window.into())
    })
}

/// Opens `folder` and writes when its first rows and all of them were on screen.
fn trace(
    browser: &Entity<Browser>,
    folder: Location,
    out: PathBuf,
    next: impl FnOnce(&mut Window, &mut App) + 'static,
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
                window.on_next_frame(move |_, _| {
                    let mut text = log.take();
                    let ms = start.elapsed().as_secs_f64() * 1000.0;
                    // Writing to a string cannot fail.
                    let _ = writeln!(text, "{event},{ms:.3}");
                    log.set(text);
                });
            }
        }
        if is_over && let Some(next) = next.take() {
            let (log, out) = (Rc::clone(&log), out.clone());
            window.on_next_frame(move |window, cx| {
                write(&out, &log.take());
                next(window, cx);
            });
        }
    })
    .detach();
}

fn write(out: &PathBuf, text: &str) {
    if let Err(error) = std::fs::write(out, text) {
        eprintln!("cannot write {}: {error}", out.display());
    }
}

/// Scrolls one step per frame, then writes the log and quits.
struct AutoScroll {
    scroll: UniformListScrollHandle,
    started: Instant,
    length: Duration,
    last: Instant,
    log: String,
    out: Option<PathBuf>,
}

impl AutoScroll {
    fn start(
        scroll: UniformListScrollHandle,
        length: Duration,
        out: Option<PathBuf>,
        window: &mut Window,
    ) {
        window.refresh();
        window.on_next_frame(move |window, cx| {
            let now = Instant::now();
            let run = Self {
                scroll,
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
        if progress >= 1.0 {
            if let Some(out) = &self.out {
                write(out, &self.log);
            }
            cx.quit();
            return;
        }
        let handle = self.scroll.0.borrow().base_handle.clone();
        let end = handle.max_offset().y;
        handle.set_offset(point(px(0.0), -end * there_and_back(progress) as f32));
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
