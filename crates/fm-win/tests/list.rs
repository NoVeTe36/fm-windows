//! Listing real folders on the machine that runs the tests.

#![expect(clippy::unwrap_used, reason = "a test may stop at the first surprise")]

use std::fs;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Command;

use fm_core::{EntryTable, Location};
use fm_engine::{DirSource, ListError};
use fm_win::WindowsSource;

/// A folder that disappears with the test, also when the test fails.
struct TempFolder(PathBuf);

impl TempFolder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("fm-win-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    /// The path in the form that skips Windows' own clean-up of names.
    fn verbatim(&self) -> PathBuf {
        PathBuf::from(format!(r"\\?\{}", self.0.display()))
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.verbatim());
    }
}

fn list(path: impl Into<PathBuf>) -> Result<EntryTable, ListError> {
    let mut all = EntryTable::default();
    WindowsSource.list(&Location::Folder(path.into()), &mut |batch| {
        all.append(&batch).unwrap();
        ControlFlow::Continue(())
    })?;
    Ok(all)
}

fn names(table: &EntryTable) -> Vec<String> {
    let mut names: Vec<_> = table.iter().map(|entry| entry.display_name()).collect();
    names.sort();
    names
}

fn touch(path: &Path) {
    fs::write(path, b"12345").unwrap();
}

#[test]
fn a_large_folder_arrives_complete_and_in_several_batches() {
    let folder = TempFolder::new("large");
    let mut expected: Vec<_> = (0..2500).map(|ix| format!("tệp số {ix}.txt")).collect();
    for name in &expected {
        touch(&folder.0.join(name));
    }
    expected.sort();

    let mut batches = 0;
    let mut all = EntryTable::default();
    WindowsSource
        .list(&Location::Folder(folder.0.clone()), &mut |batch| {
            assert!(!batch.is_empty());
            batches += 1;
            all.append(&batch).unwrap();
            ControlFlow::Continue(())
        })
        .unwrap();

    assert_eq!(names(&all), expected);
    assert!(batches > 1, "{batches}");
}

#[test]
fn an_empty_folder_is_not_an_error() {
    let folder = TempFolder::new("empty");
    assert!(list(&folder.0).unwrap().is_empty());
}

#[test]
fn entries_carry_what_the_system_knows() {
    let folder = TempFolder::new("fields");
    touch(&folder.0.join("a.txt"));
    fs::create_dir(folder.0.join("sub")).unwrap();

    let table = list(&folder.0).unwrap();

    let file = table.iter().find(|entry| !entry.is_folder()).unwrap();
    let metadata = fs::metadata(folder.0.join("a.txt")).unwrap();
    assert_eq!(file.size(), 5);
    assert_eq!(
        file.modified(),
        i64::try_from(std::os::windows::fs::MetadataExt::last_write_time(
            &metadata
        ))
        .unwrap()
    );
    let sub = table.iter().find(|entry| entry.is_folder()).unwrap();
    assert_eq!(sub.display_name(), "sub");
}

#[test]
fn paths_beyond_the_classic_limit_open() {
    let folder = TempFolder::new("long");
    let mut deep = folder.verbatim();
    while deep.as_os_str().len() < 400 {
        deep.push("n".repeat(60));
    }
    fs::create_dir_all(&deep).unwrap();
    touch(&deep.join("found"));

    let plain = deep
        .to_str()
        .unwrap()
        .trim_start_matches(r"\\?\")
        .to_owned();
    assert_eq!(names(&list(plain).unwrap()), ["found"]);
}

#[test]
fn names_that_programs_usually_cannot_use_are_listed() {
    let folder = TempFolder::new("names");
    for name in ["NUL.txt", "dot.", "space "] {
        touch(&folder.verbatim().join(name));
    }
    fs::create_dir(folder.verbatim().join("folder.")).unwrap();
    touch(&folder.verbatim().join("folder.").join("inside"));

    assert_eq!(
        names(&list(&folder.0).unwrap()),
        ["NUL.txt", "dot.", "folder.", "space "]
    );
    let name: Vec<u16> = "folder.".encode_utf16().collect();
    let Location::Folder(inside) = Location::Folder(folder.0.clone()).child(&name) else {
        panic!("not a folder");
    };
    assert_eq!(names(&list(inside).unwrap()), ["inside"]);
}

#[test]
fn a_junction_is_a_link_to_a_folder() {
    let folder = TempFolder::new("junction");
    fs::create_dir(folder.0.join("target")).unwrap();
    touch(&folder.0.join("target").join("inside"));
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(folder.0.join("link"))
        .arg(folder.0.join("target"))
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");

    let table = list(&folder.0).unwrap();
    let link = table
        .iter()
        .find(|entry| entry.display_name() == "link")
        .unwrap();
    assert!(link.is_link() && link.is_folder());
    let target = table
        .iter()
        .find(|entry| entry.display_name() == "target")
        .unwrap();
    assert!(!target.is_link());
    assert_eq!(names(&list(folder.0.join("link")).unwrap()), ["inside"]);
}

#[test]
fn what_cannot_be_listed_says_why() {
    let folder = TempFolder::new("errors");
    touch(&folder.0.join("file"));

    let missing = list(folder.0.join("missing")).unwrap_err();
    let below_missing = list(folder.0.join("missing").join("a")).unwrap_err();
    let file = list(folder.0.join("file")).unwrap_err();
    let bad_name = list(folder.0.join("a|b")).unwrap_err();

    assert_eq!(missing, ListError::NotFound);
    assert_eq!(below_missing, ListError::NotFound);
    assert_eq!(file, ListError::NotAFolder);
    assert_eq!(bad_name, ListError::NotFound);
}

#[test]
fn breaking_off_stops_at_once() {
    let folder = TempFolder::new("break");
    for ix in 0..2500 {
        touch(&folder.0.join(format!("{ix}")));
    }

    let mut batches = 0;
    WindowsSource
        .list(&Location::Folder(folder.0.clone()), &mut |_| {
            batches += 1;
            ControlFlow::Break(())
        })
        .unwrap();

    assert_eq!(batches, 1);
}

#[test]
fn the_system_drive_is_among_the_drives() {
    let system_drive = std::env::var("SystemDrive").unwrap();
    let mut all = EntryTable::default();
    WindowsSource
        .list(&Location::Drives, &mut |batch| {
            all.append(&batch).unwrap();
            ControlFlow::Continue(())
        })
        .unwrap();

    let drive = all
        .iter()
        .find(|entry| entry.display_name().starts_with(&system_drive))
        .unwrap();
    assert!(drive.is_folder());
    assert!(drive.drive().is_some());
    let Location::Folder(root) = Location::Drives.child(drive.name()) else {
        panic!("not a folder");
    };
    assert!(!list(root).unwrap().is_empty());
}
