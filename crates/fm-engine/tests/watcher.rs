use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fm_core::Location;
use fm_engine::{Change, Following, ListError, Pace, Signal, WatchError, Watcher};
use fm_testkit::{FakeWatch, Gate, WatchAnswer, folder};

const PATIENCE: Duration = Duration::from_secs(5);

/// Everything as usual, only faster.
fn quick() -> Pace {
    Pace {
        quiet: Duration::from_millis(20),
        at_most: Duration::from_millis(200),
        first_poll: Duration::from_millis(30),
        last_poll: Duration::from_millis(60),
        drives: Duration::from_millis(10),
    }
}

fn setup() -> (Arc<FakeWatch>, Watcher) {
    let watch = Arc::new(FakeWatch::default());
    (watch.clone(), Watcher::with_pace(watch, quick()))
}

fn next(following: &Following) -> Signal {
    until("a signal", || following.signals.try_recv().ok())
}

fn until<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(start.elapsed() < PATIENCE, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_burst_becomes_few_signals_and_the_last_change_counts() {
    let (watch, watcher) = setup();
    let following = watcher.follow(folder(r"C:\a"));
    assert_eq!(next(&following), Signal::Ready);

    // 600 ms without a pause of 20 ms: at most one signal per 200 ms, and one at the end.
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(600) {
        watch.report(r"C:\a", Change::Changed);
        std::thread::sleep(Duration::from_millis(1));
    }
    let during = std::iter::from_fn(|| following.signals.try_recv().ok()).count();
    assert!((1..=4).contains(&during), "{during}");
    assert_eq!(next(&following), Signal::Changed);
    std::thread::sleep(Duration::from_millis(100));
    assert!(following.signals.is_empty());
}

#[test]
fn letting_go_stops_the_watch() {
    let (watch, watcher) = setup();
    let following = watcher.follow(folder(r"C:\a"));
    assert_eq!(next(&following), Signal::Ready);
    assert_eq!(watch.running(), [Path::new(r"C:\a")]);
    drop(following);
    until("the end", || watch.running().is_empty().then_some(()));
}

#[test]
fn a_silent_server_holds_up_nothing() {
    let (watch, watcher) = setup();
    let gate = Gate::default();
    watch.set(r"\\dead\x\", WatchAnswer::Hangs(gate.clone()));

    let start = Instant::now();
    let dead = watcher.follow(folder(r"\\dead\x\"));
    let live = watcher.follow(folder(r"C:\a"));
    assert_eq!(next(&live), Signal::Ready);
    drop(dead);
    assert!(start.elapsed() < Duration::from_secs(1));

    // Once the server answers, nothing stays behind.
    gate.allow(1);
    drop(live);
    until("the end", || watch.running().is_empty().then_some(()));
}

#[test]
fn a_server_gets_two_watches_and_polls_for_the_rest() {
    let (watch, watcher) = setup();
    let gate = Gate::default();
    for path in [r"\\dead\x\1", r"\\DEAD\y\2"] {
        watch.set(path, WatchAnswer::Hangs(gate.clone()));
    }
    let first = watcher.follow(folder(r"\\dead\x\1"));
    let _second = watcher.follow(folder(r"\\DEAD\y\2"));
    // Both have to be on their way before the third comes.
    std::thread::sleep(Duration::from_millis(100));
    let third = watcher.follow(folder(r"\\dead\x\3"));
    assert_eq!(next(&third), Signal::Poll);
    assert!(watch.running().is_empty());

    // Later it gets the place of one that ended.
    drop(first);
    gate.allow(2);
    until("the third watch", || {
        watch
            .running()
            .contains(&r"\\dead\x\3".into())
            .then_some(())
    });
}

#[test]
fn a_place_that_cannot_be_watched_is_polled() {
    let (watch, watcher) = setup();
    watch.set(r"E:\", WatchAnswer::Refuses(WatchError::NotSupported));
    let following = watcher.follow(folder(r"E:\"));
    let start = Instant::now();
    for _ in 0..4 {
        assert_eq!(next(&following), Signal::Poll);
    }
    // At once, then after 30, 60 and 60 again.
    assert!(start.elapsed() >= Duration::from_millis(150));
    assert!(watch.running().is_empty());
}

#[test]
fn a_lost_folder_is_watched_again_when_it_is_back() {
    let (watch, watcher) = setup();
    let following = watcher.follow(folder(r"C:\a"));
    assert_eq!(next(&following), Signal::Ready);
    let gone = WatchError::Failed(ListError::NotFound);
    watch.set(r"C:\a", WatchAnswer::Refuses(gone));
    watch.report(r"C:\a", Change::Lost(ListError::NotFound));
    assert_eq!(next(&following), Signal::Lost(ListError::NotFound));
    assert_eq!(next(&following), Signal::Poll);

    watch.clear(r"C:\a");
    until("the watch", || {
        (next(&following) == Signal::Ready).then_some(())
    });
}

#[test]
fn a_drive_that_comes_or_goes_changes_the_drive_list() {
    let (watch, watcher) = setup();
    watch.set_drives(0b100);
    let following = watcher.follow(Location::Drives);
    assert_eq!(next(&following), Signal::Ready);
    std::thread::sleep(Duration::from_millis(50));
    assert!(following.signals.is_empty());

    watch.set_drives(0b1100);
    assert_eq!(next(&following), Signal::Changed);
    watch.set_drives(0b100);
    assert_eq!(next(&following), Signal::Changed);
}

#[test]
fn the_usual_pace() {
    let pace = Pace::default();
    assert_eq!(pace.quiet, Duration::from_millis(100));
    assert_eq!(pace.at_most, Duration::from_secs(1));
    assert_eq!(pace.first_poll, Duration::from_secs(5));
    assert_eq!(pace.last_poll, Duration::from_mins(1));
    assert_eq!(pace.drives, Duration::from_secs(2));
}
