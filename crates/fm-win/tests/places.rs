//! The places at the side, as this computer has them. Only reads.

use fm_engine::{PlaceGroup, PlaceSource};
use fm_win::WindowsPlaces;

#[test]
fn there_are_folders_and_the_drive_of_windows() {
    let pinned = WindowsPlaces.places(PlaceGroup::Pinned, &mut |_| {});
    assert!(!pinned.is_empty());
    for place in &pinned {
        assert!(
            !place.name.is_empty() && place.at.path().is_some(),
            "{place:?}"
        );
    }
    let drives = WindowsPlaces.places(PlaceGroup::Drives, &mut |_| {});
    let system = std::env::var("SystemDrive").unwrap();
    let system = drives.iter().find(|drive| drive.name.contains(&system));
    let path = system.and_then(|drive| drive.at.path()).unwrap();
    assert!(path.is_dir(), "{drives:?}");
}

/// Most computers have none of these. Asking has to be harmless there.
#[test]
fn shares_and_linux_may_be_missing() {
    for group in [PlaceGroup::Network, PlaceGroup::Linux] {
        for place in WindowsPlaces.places(group, &mut |_| {}) {
            let path = place.at.path().unwrap().to_str().unwrap();
            assert!(path.starts_with(r"\\"), "{place:?}");
        }
    }
}
