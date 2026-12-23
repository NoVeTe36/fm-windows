use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use fm_core::Location;

use crate::volume::Volume;
use crate::{Change, FolderWatch, ListError, Stop, WatchError};

/// Watches that may run on one drive or server at the same time: one for each pane.
const WATCHES_PER_VOLUME: usize = 2;

/// How long to wait for a place that another watch is about to leave.
const PLACE_WAIT: Duration = Duration::from_millis(500);
const PLACE_CHECK: Duration = Duration::from_millis(10);

/// What to do about a list that is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// From now on changes are noticed. What was read before may have missed some.
    Ready,
    Changed,
    /// Nobody can tell whether something changed; it is time to have a look. Comes at once
    /// where nothing can be watched, and then again and again.
    Poll,
    Lost(ListError),
}

/// How often signals come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
    /// Changes count as one until none came for this long.
    pub quiet: Duration,
    /// When changes never stop, a signal comes this often.
    pub at_most: Duration,
    /// Where nothing can be watched, a signal comes after this time, then after twice as
    /// long, and so on up to `last_poll`.
    pub first_poll: Duration,
    pub last_poll: Duration,
    /// How often to look for new drives.
    pub drives: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            quiet: Duration::from_millis(100),
            at_most: Duration::from_secs(1),
            first_poll: Duration::from_secs(5),
            last_poll: Duration::from_mins(1),
            drives: Duration::from_secs(2),
        }
    }
}

/// Notices changes of the locations that are shown.
///
/// Like a read, a watch on a dead server cannot be stopped. So each has a thread of its own,
/// with a limit for each volume, and a second thread that never waits for a device.
#[derive(Clone)]
pub struct Watcher {
    watch: Arc<dyn FolderWatch>,
    pace: Pace,
    places: Arc<Places>,
}

/// A location whose changes are reported until this is dropped.
pub struct Following {
    pub signals: Receiver<Signal>,
    stop: Arc<Stop>,
    news: mpsc::Sender<News>,
}

impl Drop for Following {
    fn drop(&mut self) {
        self.stop.stop();
        let _ = self.news.send(News::Stop);
    }
}

/// What the thread that sends signals hears.
enum News {
    Change(Change),
    /// The watch is over.
    Ended(Result<(), WatchError>),
    Stop,
}

impl Watcher {
    pub fn new(watch: Arc<dyn FolderWatch>) -> Self {
        Self::with_pace(watch, Pace::default())
    }

    pub fn with_pace(watch: Arc<dyn FolderWatch>, pace: Pace) -> Self {
        Self {
            watch,
            pace,
            places: Arc::default(),
        }
    }

    /// Starts to report changes of `at` and returns at once.
    pub fn follow(&self, at: Location) -> Following {
        let (sender, signals) = async_channel::unbounded();
        let (news, heard) = mpsc::channel();
        let stop = Arc::new(Stop::default());
        let follower = Follower {
            watcher: self.clone(),
            signals: sender,
            stop: Arc::clone(&stop),
            news: news.clone(),
            heard,
        };
        // Without this thread the list stays as it is until F5.
        let _ = thread::Builder::new()
            .name("follow folder".to_owned())
            .spawn(move || match at {
                Location::Drives => follower.follow_drives(),
                Location::Folder(path) => follower.follow_folder(&path),
            });
        Following {
            signals,
            stop,
            news,
        }
    }
}

/// The side that turns what happens into signals. Ends when nobody follows any more.
struct Follower {
    watcher: Watcher,
    signals: Sender<Signal>,
    stop: Arc<Stop>,
    /// For the watch.
    news: mpsc::Sender<News>,
    heard: mpsc::Receiver<News>,
}

/// Nobody follows any more.
struct Stopped;

impl Follower {
    fn follow_drives(self) {
        let mut before = self.watcher.watch.drives();
        self.send(Signal::Ready);
        while self.pause(self.watcher.pace.drives).is_ok() {
            let now = self.watcher.watch.drives();
            if now != before {
                before = now;
                self.send(Signal::Changed);
            }
        }
    }

    fn follow_folder(self, path: &Path) {
        // Ends with `Err` when nobody follows, which needs no answer.
        let _ = self.watch_or_poll(path);
    }

    fn watch_or_poll(&self, path: &Path) -> Result<(), Stopped> {
        let volume = Volume::of_path(path);
        let pace = self.watcher.pace;
        let mut can_watch = true;
        let mut is_first = true;
        let mut pause = pace.first_poll;
        loop {
            if can_watch && let Some(place) = self.place(&volume)? {
                let (was_ready, result) = self.watch(path, place)?;
                can_watch = result != Err(WatchError::NotSupported);
                if was_ready {
                    pause = pace.first_poll;
                    is_first = false;
                }
            }
            if std::mem::take(&mut is_first) {
                // Someone may be waiting for the watch before they look.
                self.send(Signal::Poll);
            }
            self.pause(pause)?;
            pause = (pause * 2).min(pace.last_poll);
            self.send(Signal::Poll);
        }
    }

    /// Waits a moment for a place, since the watch of the last location may just be ending.
    fn place(&self, volume: &Volume) -> Result<Option<Place>, Stopped> {
        let start = Instant::now();
        loop {
            let place = self.watcher.places.take(volume);
            if place.is_some() || start.elapsed() >= PLACE_WAIT {
                return Ok(place);
            }
            self.pause(PLACE_CHECK)?;
        }
    }

    /// Watches until that ends by itself. Returns whether it ever worked, and how it ended.
    fn watch(&self, path: &Path, place: Place) -> Result<(bool, Result<(), WatchError>), Stopped> {
        let spawned = thread::Builder::new()
            .name("watch folder".to_owned())
            .spawn({
                let watch = Arc::clone(&self.watcher.watch);
                let stop = Arc::clone(&self.stop);
                let news = self.news.clone();
                let path = PathBuf::from(path);
                move || {
                    let result = watch.watch(&path, &stop, &mut |change| {
                        // Fails when nobody follows, and then `stop` ends this.
                        let _ = news.send(News::Change(change));
                    });
                    drop(place);
                    let _ = news.send(News::Ended(result));
                }
            });
        if spawned.is_err() {
            return Ok((false, Ok(())));
        }
        let mut was_ready = false;
        let mut burst = Burst::default();
        loop {
            let news = match burst.due(&self.watcher.pace) {
                Some(due) => self
                    .heard
                    .recv_timeout(due.saturating_duration_since(Instant::now())),
                None => self
                    .heard
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected),
            };
            match news {
                Ok(News::Change(Change::Ready)) => {
                    was_ready = true;
                    self.send(Signal::Ready);
                }
                Ok(News::Change(Change::Changed)) => burst.add(Instant::now()),
                Ok(News::Change(Change::Lost(error))) => {
                    burst = Burst::default();
                    self.send(Signal::Lost(error));
                }
                Ok(News::Ended(result)) => {
                    if burst.due(&self.watcher.pace).is_some() {
                        self.send(Signal::Changed);
                    }
                    return Ok((was_ready, result));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Ok(News::Stop) | Err(RecvTimeoutError::Disconnected) => return Err(Stopped),
            }
            // Also when news kept coming, or a burst without a pause would never be told.
            if burst
                .due(&self.watcher.pace)
                .is_some_and(|due| due <= Instant::now())
            {
                burst = Burst::default();
                self.send(Signal::Changed);
            }
        }
    }

    /// Waits while nothing is watched.
    fn pause(&self, time: Duration) -> Result<(), Stopped> {
        match self.heard.recv_timeout(time) {
            Err(RecvTimeoutError::Timeout) => Ok(()),
            _ => Err(Stopped),
        }
    }

    fn send(&self, signal: Signal) {
        // Fails when nobody follows, and then `News::Stop` is on its way.
        let _ = self.signals.try_send(signal);
    }
}

/// Changes that become one signal.
#[derive(Clone, Copy, Default)]
struct Burst(Option<(Instant, Instant)>);

impl Burst {
    fn add(&mut self, now: Instant) {
        let first = self.0.map_or(now, |(first, _)| first);
        self.0 = Some((first, now));
    }

    /// When to tell, if there is something to tell.
    fn due(&self, pace: &Pace) -> Option<Instant> {
        let (first, last) = self.0?;
        Some((last + pace.quiet).min(first + pace.at_most))
    }
}

/// How many watches each volume has.
#[derive(Default)]
struct Places(Mutex<HashMap<Volume, usize>>);

impl Places {
    fn take(self: &Arc<Self>, volume: &Volume) -> Option<Place> {
        let mut taken = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let count = taken.entry(volume.clone()).or_default();
        if *count == WATCHES_PER_VOLUME {
            return None;
        }
        *count += 1;
        Some(Place {
            places: Arc::clone(self),
            volume: volume.clone(),
        })
    }
}

/// The right to watch on a volume, given back when dropped.
struct Place {
    places: Arc<Places>,
    volume: Volume,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut taken = self.places.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = taken.get_mut(&self.volume) {
            *count -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thousand_changes_in_three_seconds_are_four_signals_at_most() {
        let pace = Pace::default();
        let start = Instant::now();
        let mut burst = Burst::default();
        let mut told = Vec::new();
        for ix in 0..1000 {
            let now = start + Duration::from_millis(ix * 3);
            if let Some(due) = burst.due(&pace).filter(|due| *due <= now) {
                told.push(due);
                burst = Burst::default();
            }
            burst.add(now);
        }
        let last_change = start + Duration::from_millis(999 * 3);
        told.extend(burst.due(&pace));
        assert!(told.len() <= 4, "{}", told.len());
        assert!(told.last().is_some_and(|told| *told > last_change));
    }
}
