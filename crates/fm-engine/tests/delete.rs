//! What deleting promises.

use std::path::PathBuf;
use std::sync::Arc;

use fm_engine::ops::{Control, OpError, Question, RecycleBin, Recycled, Reply, Request, run};
use fm_testkit::{FakeDisk, FakePerson, Fault};

fn paths(paths: &[&str]) -> Vec<PathBuf> {
    paths.iter().map(PathBuf::from).collect()
}

fn recycle(items: &[&str]) -> Request {
    Request::Recycle {
        items: paths(items),
    }
}

fn erase(items: &[&str]) -> Request {
    Request::Erase {
        items: paths(items),
    }
}

#[test]
fn delete_never_erases_unasked() {
    for reply in [Reply::Erase, Reply::Cancel] {
        let disk = FakeDisk::new();
        disk.file(r"C:\a", "content of a");
        disk.file(r"D:\b\inner", "content of b");
        disk.file(r"C:\c", "content of c");
        disk.have_no_bin("D:");
        let watched = disk.clone();
        let person = FakePerson::new(move |_| {
            let is_remove = |call: &String| call.starts_with("remove");
            assert!(!watched.calls().iter().any(is_remove));
            reply
        });
        let request = recycle(&[r"C:\a", r"D:\b", r"C:\c"]);
        let summary = run(&request, &disk, &disk, &person, &Control::default());
        let question = Question::Erase {
            items: paths(&[r"D:\b"]),
            instead_of_recycling: true,
        };
        assert_eq!(person.asked(), [question]);
        assert_eq!(disk.recycled(), paths(&[r"C:\a", r"C:\c"]));
        if reply == Reply::Erase {
            assert_eq!(disk.tree(), <[&str; 0]>::default());
            assert_eq!((summary.done, summary.erased, summary.skipped), (3, 0, 0));
        } else {
            assert_eq!(disk.tree(), [r"D:\b\inner = content of b"]);
            assert_eq!((summary.done, summary.erased, summary.skipped), (2, 0, 1));
        }
    }
}

#[test]
fn erasing_asks_first() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    let person = FakePerson::new(|question| question.replies()[0]);
    let summary = run(
        &erase(&[r"C:\a"]),
        &disk,
        &disk,
        &person,
        &Control::default(),
    );
    assert_eq!(person.asked().len(), 1);
    assert_eq!(disk.tree(), [r"C:\a = content"]);
    assert_eq!(summary.skipped, 1);
}

#[test]
fn erasing_a_link_leaves_its_target() {
    let disk = FakeDisk::new();
    disk.file(r"C:\target\file", "content");
    disk.link(r"C:\folder\link", r"C:\target");
    disk.link(r"C:\link", r"C:\target");
    let person = FakePerson::new(|_| Reply::Erase);
    let request = erase(&[r"C:\folder", r"C:\link"]);
    let summary = run(&request, &disk, &disk, &person, &Control::default());
    assert_eq!(summary.failed, []);
    assert_eq!(disk.tree(), [r"C:\target\file = content"]);
}

#[test]
fn erasing_stops_at_a_changed_file() {
    let disk = FakeDisk::new();
    disk.file(r"C:\folder\a", "content");
    let other = disk.clone();
    disk.before("remove", move || {
        other.take(r"C:\folder\a");
        other.file(r"C:\folder\a", "another file");
    });
    let person = FakePerson::new(|_| Reply::Erase);
    let request = erase(&[r"C:\folder"]);
    let summary = run(&request, &disk, &disk, &person, &Control::default());
    assert_eq!(summary.failed.len(), 1);
    assert_eq!(summary.failed[0].error, OpError::Changed);
    assert_eq!(disk.tree(), [r"C:\folder\a = another file"]);
}

#[test]
fn a_file_replaced_during_the_question_stays() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    let other = disk.clone();
    let person = FakePerson::new(move |_| {
        other.take(r"C:\a");
        other.file(r"C:\a", "another file");
        Reply::Erase
    });
    let request = erase(&[r"C:\a"]);
    let summary = run(&request, &disk, &disk, &person, &Control::default());
    assert_eq!(summary.failed[0].error, OpError::Changed);
    assert_eq!(disk.tree(), [r"C:\a = another file"]);
}

/// A bin that erases, as Windows does when it changes its mind.
struct Shredder;

impl RecycleBin for Shredder {
    fn recycle(
        &self,
        items: &[PathBuf],
        _: &fm_engine::Stop,
        on: &mut dyn FnMut(usize, Recycled),
    ) -> Result<(), OpError> {
        on(0, Recycled::Erased);
        assert!(items.len() > 1);
        Err(OpError::Disconnected)
    }
}

#[test]
fn erased_is_not_called_recycled() {
    let disk = FakeDisk::new();
    let person = FakePerson::new(|question| panic!("{question:?}"));
    let request = recycle(&[r"C:\a", r"C:\b"]);
    let summary = run(&request, &disk, &Shredder, &person, &Control::default());
    assert_eq!((summary.done, summary.erased), (0, 1));
    // Nobody said anything about the second, so it was not done.
    assert_eq!(summary.failed.len(), 1);
    assert_eq!(summary.failed[0].item, PathBuf::from(r"C:\b"));
}

#[test]
fn every_failed_step_is_told() {
    let tree = || {
        let disk = FakeDisk::new();
        disk.file(r"C:\one\a", "content of a");
        disk.file(r"C:\one\two\b", "content of b");
        disk.link(r"C:\one\link", r"C:\kept");
        disk.file(r"C:\kept\c", "content of c");
        disk.file(r"C:\d", "content of d");
        disk
    };
    let request = erase(&[r"C:\one", r"C:\d"]);
    let undisturbed = tree();
    let person = FakePerson::new(|_| Reply::Erase);
    run(
        &request,
        &undisturbed,
        &undisturbed,
        &person,
        &Control::default(),
    );
    assert_eq!(undisturbed.tree(), [r"C:\kept\c = content of c"]);
    for n in 1..=undisturbed.calls().len() {
        for fault in [
            Fault::Error(OpError::AccessDenied),
            Fault::Error(OpError::Disconnected),
            Fault::Gone,
        ] {
            let disk = tree();
            disk.fail_at(n, fault);
            let person = FakePerson::new(|question| match question {
                Question::Stuck { .. } => Reply::Cancel,
                _ => Reply::Erase,
            });
            let summary = run(&request, &disk, &disk, &person, &Control::default());
            let now = disk.tree();
            assert!(now.contains(&r"C:\kept\c = content of c".to_owned()));
            let is_told = !summary.failed.is_empty() || summary.is_cancelled;
            assert!(is_told || now.len() == 1, "call {n}: {summary:?} {now:?}");
        }
    }
}

#[test]
fn a_stop_leaves_the_rest() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    disk.file(r"C:\b", "content");
    let control = Arc::new(Control::default());
    let stop = Arc::clone(&control);
    disk.before("recycle", move || stop.stop());
    let person = FakePerson::new(|question| panic!("{question:?}"));
    let request = recycle(&[r"C:\a", r"C:\b"]);
    let summary = run(&request, &disk, &disk, &person, &control);
    assert!(summary.is_cancelled);
    assert_eq!(disk.tree(), [r"C:\b = content"]);
}

#[test]
fn a_listing_that_lags_behind_does_not_matter() {
    let disk = FakeDisk::new();
    disk.file(r"C:\folder\a", "content");
    disk.list_late();
    let person = FakePerson::new(|_| Reply::Erase);
    let request = erase(&[r"C:\folder"]);
    let summary = run(&request, &disk, &disk, &person, &Control::default());
    assert_eq!(summary.failed, []);
    assert_eq!(disk.tree(), <[&str; 0]>::default());
}

#[test]
fn a_folder_replaced_during_the_question_stays() {
    let disk = FakeDisk::new();
    disk.file(r"C:\folder\a", "content");
    let other = disk.clone();
    let person = FakePerson::new(move |_| {
        other.take(r"C:\folder\a");
        other.take(r"C:\folder");
        other.file(r"C:\folder\b", "another file");
        Reply::Erase
    });
    let request = erase(&[r"C:\folder"]);
    let summary = run(&request, &disk, &disk, &person, &Control::default());
    assert_eq!(summary.failed.len(), 1);
    assert_eq!(summary.failed[0].error, OpError::Changed);
    assert_eq!(disk.tree(), [r"C:\folder\b = another file"]);
}
