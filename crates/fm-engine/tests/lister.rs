//! Reading folders in the background, against folders that misbehave.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use fm_core::Location;
use fm_engine::{Event, ListError, Lister, Listing};
use fm_testkit::{Answer, FakeSource, Gate, folder};

const PATIENCE: Duration = Duration::from_secs(5);

fn setup() -> (Arc<FakeSource>, Lister) {
    let source = Arc::new(FakeSource::default());
    (source.clone(), Lister::new(source))
}

fn wait_until(what: &str, mut happened: impl FnMut() -> bool) {
    let start = Instant::now();
    while !happened() {
        assert!(start.elapsed() < PATIENCE, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The next event in short form.
fn next(listing: &Listing) -> String {
    let mut event = None;
    wait_until("an event", || {
        event = listing.events.try_recv().ok();
        event.is_some()
    });
    match event.unwrap() {
        Event::Batch(table) => table
            .iter()
            .map(|entry| entry.display_name())
            .collect::<Vec<_>>()
            .join(" "),
        Event::Slow => "slow".to_owned(),
        Event::Done => "done".to_owned(),
        Event::Failed(error) => format!("{error:?}"),
    }
}

#[test]
fn events_arrive_in_order() {
    let (source, lister) = setup();
    source.set(r"C:\", Answer::names(&["a", "b"]).then(&["c"]));

    let listing = lister.open(folder(r"C:\"));

    assert_eq!(
        [next(&listing), next(&listing), next(&listing)],
        ["a b", "c", "done"]
    );
}

#[test]
fn an_error_ends_the_listing() {
    let (_source, lister) = setup();
    let listing = lister.open(folder(r"C:\missing"));
    assert_eq!(next(&listing), format!("{:?}", ListError::NotFound));
}

#[test]
fn dropping_a_listing_stops_the_reader() {
    let (source, lister) = setup();
    let gate = Gate::default();
    source.set(
        r"C:\",
        Answer::names(&["a"])
            .then(&["b"])
            .then(&["c"])
            .behind(&gate),
    );
    let listing = lister.open(folder(r"C:\"));
    gate.allow(1);
    assert_eq!(next(&listing), "a");

    drop(listing);
    gate.allow(1);

    wait_until("the reader to stop", || source.broken_off() == 1);
}

#[test]
fn a_silent_folder_is_reported_as_slow_once() {
    let (source, lister) = setup();
    let gate = Gate::default();
    source.set(r"C:\", Answer::names(&["a"]).behind(&gate));

    let start = Instant::now();
    let listing = lister.open(folder(r"C:\"));

    assert_eq!(next(&listing), "slow");
    assert!(start.elapsed() >= Duration::from_secs(2));
    gate.allow(2);
    assert_eq!([next(&listing), next(&listing)], ["a", "done"]);
}

#[test]
fn a_dead_server_holds_up_nothing_else() {
    let (source, lister) = setup();
    let gate = Gate::default();
    source.set(r"\\dead\share\", Answer::names(&["late"]).behind(&gate));
    source.set(r"\\DEAD\other\", Answer::names(&["late"]).behind(&gate));
    source.set(r"C:\", Answer::names(&["a"]));
    source.set_drives(Answer::names(&["C:\\"]));

    let first = lister.open(folder(r"\\dead\share\"));
    let second = lister.open(folder(r"\\DEAD\other\"));
    wait_until("both reads to start", || source.calls().len() == 2);
    let third = lister.open(folder(r"\\dead\share\"));

    assert_eq!(next(&lister.open(folder(r"C:\"))), "a");
    assert_eq!(next(&lister.open(Location::Drives)), "C:");
    assert_eq!(next(&third), "slow");
    let to_server = |source: &FakeSource| {
        let is_server = |at: &&Location| at.path().is_some_and(|path| !path.starts_with("C:"));
        source.calls().iter().filter(is_server).count()
    };
    assert_eq!(to_server(&source), 2, "no third thread for the server");

    // Once the server answers, the waiting read gets its turn.
    drop((first, second));
    gate.allow(4);
    assert_eq!([next(&third), next(&third)], ["late", "done"]);
}

#[test]
fn a_read_nobody_waits_for_any_more_never_starts() {
    let (source, lister) = setup();
    let gate = Gate::default();
    source.set(r"C:\a", Answer::default().behind(&gate));
    source.set(r"C:\b", Answer::names(&["b"]));
    let _held = [lister.open(folder(r"C:\a")), lister.open(folder(r"C:\a"))];
    wait_until("both reads to start", || source.calls().len() == 2);

    for _ in 0..50 {
        drop(lister.open(folder(r"C:\skipped")));
    }
    let wanted = lister.open(folder(r"C:\b"));
    gate.allow(2);

    assert_eq!(next(&wanted), "b");
    assert!(!source.calls().contains(&folder(r"C:\skipped")));
}

#[test]
fn a_read_that_comes_as_a_reader_leaves_is_not_forgotten() {
    let (source, lister) = setup();
    source.set(r"C:\", Answer::default());
    for _ in 0..200 {
        let listings = [(); 4].map(|()| lister.open(folder(r"C:\")));
        for listing in &listings {
            assert_eq!(next(listing), "done");
        }
    }
}
