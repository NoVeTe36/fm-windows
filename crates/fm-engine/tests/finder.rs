//! Searching folders in the background, against folders that misbehave.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fm_core::{EntryTable, Filter, RawEntry};
use fm_engine::{FindEvent, FindSummary, Finder, Finding, ListError, MOST_FOUND, Search};
use fm_testkit::{Answer, FakeSource, Gate, folder};

const PATIENCE: Duration = Duration::from_secs(10);

const FOLDER: u32 = 0x10;
const HIDDEN: u32 = 0x2;
const LINK: u32 = 0x400;
const ONLINE: u32 = 0x40_0000;
const MOUNT_POINT: u32 = 0xA000_0003;

fn setup() -> (Arc<FakeSource>, Finder) {
    let source = Arc::new(FakeSource::default());
    (source.clone(), Finder::new(source))
}

fn search(root: &str, text: &str) -> Search {
    Search {
        root: root.into(),
        filter: Filter::new(text),
        shows_hidden: false,
    }
}

fn wait_until(what: &str, mut happened: impl FnMut() -> bool) {
    let start = Instant::now();
    while !happened() {
        assert!(start.elapsed() < PATIENCE, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Entries with chosen attributes.
fn special(entries: &[(&str, u32)]) -> Answer {
    let mut table = EntryTable::default();
    for (name, attributes) in entries {
        let name: Vec<u16> = name.encode_utf16().collect();
        let entry = RawEntry {
            name: &name,
            size: 0,
            modified: 0,
            attributes: *attributes,
            reparse_tag: MOUNT_POINT,
            drive: None,
        };
        table.push(entry).unwrap();
    }
    Answer::default().then_table(table)
}

fn next(finding: &Finding) -> FindEvent {
    let mut event = None;
    wait_until("an event", || {
        event = finding.events.try_recv().ok();
        event.is_some()
    });
    event.unwrap()
}

/// Everything found, in order of the paths, and how it ended.
fn all(finding: &Finding) -> (Vec<PathBuf>, Result<FindSummary, ListError>) {
    let mut paths = Vec::new();
    let end = loop {
        match next(finding) {
            FindEvent::Found(found) => {
                paths.extend((0..found.table().len() as u32).filter_map(|ix| found.path(ix)));
            }
            FindEvent::Done(summary) => break Ok(summary),
            FindEvent::Failed(error) => break Err(error),
            FindEvent::Progress { .. } | FindEvent::Slow => {}
        }
    };
    paths.sort();
    (paths, end)
}

fn paths(paths: &[&str]) -> Vec<PathBuf> {
    paths.iter().map(PathBuf::from).collect()
}

#[test]
fn finds_files_and_folders_below_but_not_the_folder_itself() {
    let (source, finder) = setup();
    source.set(
        r"C:\Ảnh",
        Answer::names(&["ảnh.png", "other\\"]).then(&["ANH cũ\\"]),
    );
    source.set(r"C:\Ảnh\other", Answer::names(&["x", "y anh"]));
    source.set(r"C:\Ảnh\ANH cũ", Answer::names(&["a.txt"]));

    let (found, end) = all(&finder.start(search(r"C:\Ảnh", "anh")));

    let mut expected = paths(&[r"C:\Ảnh\ảnh.png", r"C:\Ảnh\ANH cũ", r"C:\Ảnh\other\y anh"]);
    expected.sort();
    assert_eq!(found, expected);
    assert_eq!(end, Ok(FindSummary::default()));
}

#[test]
fn finds_in_every_depth() {
    const DEPTH: usize = 3000;
    let (source, finder) = setup();
    let mut path = String::from(r"C:\d");
    for _ in 0..DEPTH {
        source.set(&path, Answer::names(&["d\\", "hit"]));
        path.push_str(r"\d");
    }
    source.set(&path, Answer::names(&["hit"]));

    let (found, end) = all(&finder.start(search(r"C:\d", "hit")));

    assert_eq!(found.len(), DEPTH + 1);
    assert_eq!(end, Ok(FindSummary::default()));
}

#[test]
fn links_and_online_folders_are_not_entered() {
    let (source, finder) = setup();
    source.set(
        r"C:\",
        special(&[
            ("real x", FOLDER),
            ("link x", FOLDER | LINK),
            ("online x", FOLDER | ONLINE),
            ("hidden x", FOLDER | HIDDEN),
        ]),
    );
    for name in ["real", "link", "online", "hidden"] {
        source.set(format!(r"C:\{name} x"), Answer::names(&["x"]));
    }

    let (found, end) = all(&finder.start(search(r"C:\", "x")));

    assert_eq!(
        found,
        paths(&[r"C:\link x", r"C:\online x", r"C:\real x", r"C:\real x\x"])
    );
    assert_eq!(end.unwrap().online_only, 1);
    assert_eq!(source.calls(), [folder(r"C:\"), folder(r"C:\real x")]);

    let shows_hidden = Search {
        shows_hidden: true,
        ..search(r"C:\", "x")
    };
    let (found, _) = all(&finder.start(shows_hidden));
    assert!(found.contains(&r"C:\hidden x\x".into()));
}

#[test]
fn one_locked_folder_does_not_end_the_search() {
    let (source, finder) = setup();
    source.set(r"C:\", Answer::names(&["a\\", "locked\\", "gone\\", "b\\"]));
    source.set(r"C:\a", Answer::names(&["hit"]));
    source.set(r"C:\locked", Answer::error(ListError::AccessDenied));
    source.set(r"C:\b", Answer::names(&["hit"]));

    let (found, end) = all(&finder.start(search(r"C:\", "hit")));

    assert_eq!(found, paths(&[r"C:\a\hit", r"C:\b\hit"]));
    let expected = FindSummary {
        unread: 1,
        ..FindSummary::default()
    };
    assert_eq!(end, Ok(expected));
}

#[test]
fn a_folder_that_cannot_be_read_at_all_is_a_failure() {
    let (_source, finder) = setup();
    let (found, end) = all(&finder.start(search(r"C:\missing", "x")));
    assert!(found.is_empty());
    assert_eq!(end, Err(ListError::NotFound));
}

#[test]
fn dropping_the_search_stops_every_thread() {
    let (source, finder) = setup();
    let gate = Gate::default();
    let names: Vec<String> = (0..100).map(|ix| format!("{ix}\\")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    source.set(r"C:\", Answer::names(&names));
    for ix in 0..100 {
        source.set(format!(r"C:\{ix}"), Answer::names(&["hit"]).behind(&gate));
    }
    let finding = finder.start(search(r"C:\", "hit"));
    wait_until("four readers", || source.calls().len() == 5);
    drop(finding);
    gate.allow(1000);
    // The next search on the drive starts at once and is not mixed up with the old one.
    let (found, _) = all(&finder.start(search(r"C:\7", "hit")));
    assert_eq!(found, paths(&[r"C:\7\hit"]));
    std::thread::sleep(Duration::from_millis(50));
    assert!(source.calls().len() <= 5 + 1, "{}", source.calls().len());
}

#[test]
fn a_silent_server_holds_up_only_itself() {
    let (source, finder) = setup();
    let gate = Gate::default();
    let dead = r"\\dead\share\";
    source.set(dead, Answer::names(&["x"]).behind(&gate));
    source.set(r"C:\", Answer::names(&["x"]));
    let hanging = [(); 2].map(|()| finder.start(search(dead, "x")));
    let third = finder.start(search(dead, "x"));
    assert_eq!(all(&finder.start(search(r"C:\", "x"))).0.len(), 1);
    // All three say so, also the one that waits for its turn.
    for finding in hanging.iter().chain([&third]) {
        assert!(matches!(next(finding), FindEvent::Slow));
    }
    drop(hanging);
    assert_eq!(source.calls().len(), 3);
    gate.allow(1000);
    assert_eq!(all(&third).0.len(), 1);
}

#[test]
fn stops_at_the_limit() {
    let (source, finder) = setup();
    let names: Vec<String> = (0..1000).map(|ix| format!("x{ix}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let folders: Vec<String> = (0..=MOST_FOUND / 1000)
        .map(|ix| format!("{ix}\\"))
        .collect();
    let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
    source.set(r"C:\", Answer::names(&folders));
    for ix in 0..folders.len() {
        source.set(format!(r"C:\{ix}"), Answer::names(&names));
    }

    let (mut found, end) = all(&finder.start(search(r"C:\", "x")));

    assert_eq!(found.len(), MOST_FOUND);
    found.dedup();
    assert_eq!(found.len(), MOST_FOUND);
    assert!(end.unwrap().is_cut);
}

#[test]
fn says_how_far_it_is() {
    let (source, finder) = setup();
    let gate = Gate::default();
    source.set(r"C:\", Answer::names(&["a\\", "b"]));
    source.set(r"C:\a", Answer::names(&["c"]).then(&["d"]).behind(&gate));
    let finding = finder.start(search(r"C:\", "nothing"));
    wait_until("the inner folder", || source.calls().len() == 2);
    std::thread::sleep(Duration::from_millis(150));
    gate.allow(1000);
    match next(&finding) {
        FindEvent::Progress { folders, entries } => assert_eq!((folders, entries), (1, 3)),
        other => panic!("{other:?}"),
    }
}
