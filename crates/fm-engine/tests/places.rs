//! Reading the places at the side of the window.

use std::sync::Arc;
use std::time::Duration;

use fm_engine::{Place, PlaceGroup, PlaceReader};
use fm_testkit::{FakePlaces, Gate};

fn names(places: &[Place]) -> Vec<&str> {
    places.iter().map(|place| place.name.as_str()).collect()
}

#[test]
fn a_group_that_hangs_holds_up_no_other() {
    let gate = Gate::default();
    let source = Arc::new(FakePlaces::default());
    source.set(PlaceGroup::Pinned, &[("Downloads", r"C:\d")]);
    source.set(PlaceGroup::Drives, &[("C:", r"C:\"), ("D:", r"D:\")]);
    source.set_behind(PlaceGroup::Network, &[("docs", r"\\nas\docs\")], &gate);
    let reader = PlaceReader::new(source);
    assert!(reader.read.is_empty());

    reader.refresh();
    let mut read: Vec<_> = (0..3)
        .map(|_| reader.read.recv_blocking().unwrap())
        .collect();
    read.sort_by_key(|&(group, _)| group as usize);
    assert_eq!(names(&read[0].1), ["Downloads"]);
    assert_eq!(names(&read[1].1), ["C:", "D:"]);
    assert_eq!(read[2], (PlaceGroup::Linux, Vec::new()));

    gate.allow(1);
    let (group, places) = reader.read.recv_blocking().unwrap();
    assert_eq!((group, names(&places)), (PlaceGroup::Network, vec!["docs"]));
}

/// Windows changes hands often. A dead server must not gather a thread each time.
#[test]
fn a_group_is_read_once_at_a_time_and_once_more_after_that() {
    let gate = Gate::default();
    let source = Arc::new(FakePlaces::default());
    source.set_behind(PlaceGroup::Network, &[("old", r"\\nas\old\")], &gate);
    let reader = PlaceReader::new(source.clone());
    let reads = || {
        let reads = source.reads();
        reads
            .iter()
            .filter(|&&group| group == PlaceGroup::Network)
            .count()
    };
    for _ in 0..5 {
        reader.refresh();
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(reads(), 1);

    source.set(PlaceGroup::Network, &[("new", r"\\nas\new\")]);
    gate.allow(1);
    let mut network = Vec::new();
    while network.len() < 2 {
        let (group, places) = reader.read.recv_blocking().unwrap();
        if group == PlaceGroup::Network {
            network.push(places[0].name.clone());
        }
    }
    assert_eq!(network, ["old", "new"]);
    assert_eq!(reads(), 2);
}

/// A disk that never answers must not hide the others, nor make them flicker later.
#[test]
fn the_first_time_shows_what_is_known_so_far() {
    let gate = Gate::default();
    let source = Arc::new(FakePlaces::default());
    let all = [("C:", r"C:\"), ("D:", r"D:\")];
    source.set_early(PlaceGroup::Drives, &all[..1], &all, &gate);
    let reader = PlaceReader::new(source);
    let next = || {
        loop {
            let (group, places) = reader.read.recv_blocking().unwrap();
            if group == PlaceGroup::Drives {
                return places.len();
            }
        }
    };
    reader.refresh();
    assert_eq!(next(), 1);
    gate.allow(1);
    assert_eq!(next(), 2);

    std::thread::sleep(Duration::from_millis(50));
    reader.refresh();
    gate.allow(1);
    assert_eq!(next(), 2);
}
