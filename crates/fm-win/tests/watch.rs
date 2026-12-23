//! Watching real folders on the machine that runs the tests.

#![expect(clippy::unwrap_used, reason = "a test may stop at the first surprise")]

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use fm_engine::{Change, FolderWatch, ListError, Stop, WatchError};
use fm_win::WindowsWatch;

const PATIENCE: Duration = Duration::from_secs(10);

/// A folder that disappears with the test, also when the test fails.
struct TempFolder(PathBuf);

impl TempFolder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("fm-watch-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A watch on a thread of its own, stopped with the test.
struct Watch {
    changes: mpsc::Receiver<Change>,
    stop: Arc<Stop>,
    thread: Option<JoinHandle<Result<(), WatchError>>>,
}

impl Watch {
    fn start(path: PathBuf) -> Self {
        let (sender, changes) = mpsc::channel();
        let stop = Arc::new(Stop::default());
        let thread = thread::spawn({
            let stop = Arc::clone(&stop);
            move || {
                WindowsWatch.watch(&path, &stop, &mut |change| {
                    let _ = sender.send(change);
                })
            }
        });
        Self {
            changes,
            stop,
            thread: Some(thread),
        }
    }

    /// Starts and waits until changes count.
    fn ready(path: PathBuf) -> Self {
        let watch = Self::start(path);
        assert_eq!(watch.next(), Change::Ready);
        watch
    }

    fn next(&self) -> Change {
        self.changes.recv_timeout(PATIENCE).unwrap()
    }

    /// Forgets what comes until nothing has come for a while.
    fn settle(&self) {
        while self
            .changes
            .recv_timeout(Duration::from_millis(300))
            .is_ok()
        {}
    }

    fn end(mut self) -> Result<(), WatchError> {
        let thread = self.thread.take().unwrap();
        thread.join().unwrap()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.stop();
    }
}

#[test]
fn every_kind_of_change_is_reported() {
    let folder = TempFolder::new("kinds");
    let (a, b) = (folder.0.join("a.txt"), folder.0.join("b.txt"));
    let watch = Watch::ready(folder.0.clone());

    fs::write(&a, b"").unwrap();
    assert_eq!(watch.next(), Change::Changed);
    watch.settle();
    fs::write(&a, b"longer").unwrap();
    assert_eq!(watch.next(), Change::Changed);
    watch.settle();
    fs::rename(&a, &b).unwrap();
    assert_eq!(watch.next(), Change::Changed);
    watch.settle();
    fs::remove_file(&b).unwrap();
    assert_eq!(watch.next(), Change::Changed);
    watch.settle();
    fs::create_dir(folder.0.join("sub")).unwrap();
    assert_eq!(watch.next(), Change::Changed);
}

#[test]
fn changes_deeper_down_are_not_reported() {
    let folder = TempFolder::new("sub");
    let deep = folder.0.join("sub").join("deep");
    fs::create_dir_all(&deep).unwrap();
    let watch = Watch::ready(folder.0.clone());
    watch.settle();

    // Two levels down, because a change in `sub` itself is one to its entry in this list.
    for ix in 0..10 {
        fs::write(deep.join(format!("{ix}")), b"new").unwrap();
    }

    let next = watch.changes.recv_timeout(Duration::from_millis(500));
    assert_eq!(next, Err(mpsc::RecvTimeoutError::Timeout));
}

#[test]
fn a_watch_stops_at_once_and_lets_go_of_the_folder() {
    let folder = TempFolder::new("stop");
    let watch = Watch::ready(folder.0.clone());

    let started = std::time::Instant::now();
    watch.stop.stop();
    assert_eq!(watch.end(), Ok(()));
    assert!(started.elapsed() < Duration::from_secs(1));

    let elsewhere = folder.0.with_extension("moved");
    fs::rename(&folder.0, &elsewhere).unwrap();
    fs::rename(&elsewhere, &folder.0).unwrap();
}

#[test]
fn a_watch_stopped_before_it_starts_ends() {
    let folder = TempFolder::new("early");
    let stop = Stop::default();
    stop.stop();
    assert_eq!(WindowsWatch.watch(&folder.0, &stop, &mut |_| {}), Ok(()));
}

#[test]
fn a_watched_folder_can_be_deleted() {
    let folder = TempFolder::new("deleted");
    let watch = Watch::ready(folder.0.clone());

    fs::remove_dir(&folder.0).unwrap();

    let last = loop {
        match watch.next() {
            Change::Changed => {}
            other => break other,
        }
    };
    assert_eq!(last, Change::Lost(ListError::NotFound));
    assert_eq!(watch.end(), Ok(()));
    // Nothing holds the name any more.
    fs::create_dir(&folder.0).unwrap();
}

#[test]
fn a_watched_folder_that_was_moved_is_gone() {
    // Deleting in Explorer is this too: a move to the Recycle Bin.
    let folder = TempFolder::new("moved");
    let elsewhere = TempFolder::new("elsewhere");
    let watch = Watch::ready(folder.0.clone());

    fs::rename(&folder.0, elsewhere.0.join("moved")).unwrap();

    assert_eq!(watch.next(), Change::Lost(ListError::NotFound));
    assert_eq!(watch.end(), Ok(()));
}

#[test]
fn another_folder_with_the_same_name_is_watched_instead() {
    let folder = TempFolder::new("replaced");
    let elsewhere = TempFolder::new("replaced-old");
    let watch = Watch::ready(folder.0.clone());

    fs::rename(&folder.0, elsewhere.0.join("old")).unwrap();
    fs::create_dir(&folder.0).unwrap();

    assert_eq!(watch.next(), Change::Changed);
    watch.settle();
    fs::write(folder.0.join("a.txt"), b"").unwrap();
    assert_eq!(watch.next(), Change::Changed);
}

#[test]
fn a_flood_of_changes_is_not_lost() {
    let folder = TempFolder::new("flood");
    let (reached, held) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let (sender, changes) = mpsc::channel();
    let stop = Arc::new(Stop::default());
    let thread = thread::spawn({
        let (path, stop) = (folder.0.clone(), Arc::clone(&stop));
        move || {
            WindowsWatch.watch(&path, &stop, &mut |change| {
                if change == Change::Ready {
                    reached.send(()).unwrap();
                    released.recv().unwrap();
                } else {
                    let _ = sender.send(change);
                }
            })
        }
    });
    held.recv_timeout(PATIENCE).unwrap();
    for ix in 0..5000 {
        fs::write(folder.0.join(format!("a rather long file name {ix}")), b"").unwrap();
    }

    release.send(()).unwrap();

    assert_eq!(changes.recv_timeout(PATIENCE), Ok(Change::Changed));
    stop.stop();
    assert_eq!(thread.join().unwrap(), Ok(()));
}

#[test]
fn a_missing_folder_and_a_file_say_so() {
    let folder = TempFolder::new("wrong");
    let file = folder.0.join("file");
    fs::write(&file, b"").unwrap();

    let missing = Watch::start(folder.0.join("missing")).end();
    assert_eq!(missing, Err(WatchError::Failed(ListError::NotFound)));
    assert!(Watch::start(file).end().is_err());
}

#[test]
fn the_drive_of_the_temporary_folder_is_among_the_drives() {
    let path = std::env::temp_dir();
    let letter = path.to_str().unwrap().as_bytes()[0].to_ascii_uppercase();
    assert_ne!(WindowsWatch.drives() & (1 << (letter - b'A')), 0);
}
