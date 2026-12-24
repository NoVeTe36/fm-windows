//! What copying promises, on drives that fail at every step.

use std::path::PathBuf;
use std::sync::Arc;

use fm_engine::ops::{Control, Media, OpError, Question, Reply, Request, Summary, run};
use fm_testkit::{FakeDisk, FakePerson, Fault};

fn paths(paths: &[&str]) -> Vec<PathBuf> {
    paths.iter().map(PathBuf::from).collect()
}

fn copy(items: &[&str], to: &str) -> Request {
    Request::Copy {
        items: paths(items),
        to: to.into(),
    }
}

/// Runs a copy and gives each question the safe answer, the first of them all.
fn copy_safely(disk: &FakeDisk, items: &[&str], to: &str) -> (Summary, Vec<Question>) {
    let person = FakePerson::new(|question| question.replies()[0]);
    let summary = run(&copy(items, to), disk, disk, &person, &Control::default());
    (summary, person.asked())
}

/// Twelve things, with a link, folders in folders and a name that is taken.
fn tree() -> FakeDisk {
    let disk = FakeDisk::new();
    disk.file(r"C:\from\a.txt", "content of a");
    disk.file(r"C:\from\b.txt", "content of b");
    disk.file(r"C:\from\one\c.txt", "content of c");
    disk.file(r"C:\from\one\d.txt", "content of d");
    disk.file(r"C:\from\one\two\e.txt", "content of e");
    disk.file(r"C:\from\one\two\f.txt", "content of f");
    disk.folder(r"C:\from\one\two\empty");
    disk.link(r"C:\from\one\link", r"C:\elsewhere");
    disk.file(r"C:\from\g.txt", "content of g");
    disk.file(r"C:\elsewhere\kept.txt", "not to be touched");
    disk.file(r"D:\to\one\c.txt", "already there");
    disk.file(r"D:\to\b.txt", "there before");
    disk
}

const TOP: [&str; 4] = [
    r"C:\from\a.txt",
    r"C:\from\b.txt",
    r"C:\from\one",
    r"C:\from\g.txt",
];

/// The lines about one drive.
fn on(disk: &FakeDisk, drive: &str) -> Vec<String> {
    let mut lines = disk.tree();
    lines.retain(|line| line.starts_with(drive));
    lines
}

fn is_temp(line: &str) -> bool {
    line.contains(r"\~fm-")
}

#[test]
fn a_tree_arrives_whole_beside_what_was_there() {
    let disk = tree();
    let source = on(&disk, "C:");
    let (summary, asked) = copy_safely(&disk, &TOP, r"D:\to");
    assert_eq!(on(&disk, "C:"), source);
    assert_eq!(
        on(&disk, "D:"),
        [
            r"D:\to\a.txt = content of a",
            r"D:\to\b (2).txt = content of b",
            r"D:\to\b.txt = there before",
            r"D:\to\g.txt = content of g",
            r"D:\to\one\c (2).txt = content of c",
            r"D:\to\one\c.txt = already there",
            r"D:\to\one\d.txt = content of d",
            r"D:\to\one\link -> C:\elsewhere",
            r"D:\to\one\two\e.txt = content of e",
            r"D:\to\one\two\empty\",
            r"D:\to\one\two\f.txt = content of f",
        ]
    );
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert_eq!((summary.done, &*summary.failed), (8, &[][..]));
    let added = [
        r"D:\to\a.txt",
        r"D:\to\b (2).txt",
        r"D:\to\one",
        r"D:\to\g.txt",
    ];
    assert_eq!(summary.added, paths(&added));
}

/// The same drives, which also copy right to the real name.
fn tree_in_place() -> FakeDisk {
    let disk = tree();
    disk.allow_in_place();
    disk
}

#[test]
fn every_single_failure_leaves_the_files_whole() {
    fail_everywhere(tree);
    fail_everywhere(tree_in_place);
}

fn fail_everywhere(tree: fn() -> FakeDisk) {
    let undisturbed = tree();
    copy_safely(&undisturbed, &TOP, r"D:\to");
    let calls = undisturbed.calls().len();
    assert!(calls > 50, "{calls}");
    let whole = on(&undisturbed, "D:");
    let source = on(&tree(), "C:");
    let before = on(&tree(), "D:");

    for n in 1..=calls {
        for kind in 0..5 {
            let disk = tree();
            let control = Arc::new(Control::default());
            let fault = match kind {
                0 => Fault::Error(OpError::AccessDenied),
                1 => Fault::Error(OpError::Disconnected),
                2 => Fault::Error(OpError::DiskFull),
                3 => Fault::Gone,
                _ => {
                    let control = Arc::clone(&control);
                    Fault::First(Arc::new(move || control.stop()))
                }
            };
            disk.fail_at(n, fault);
            let person = FakePerson::new(|question| match question {
                Question::Stuck { .. } => Reply::Cancel,
                question => question.replies()[0],
            });
            let summary = run(&copy(&TOP, r"D:\to"), &disk, &disk, &person, &control);
            let now = on(&disk, "D:");
            let at = format!("call {n}, fault {kind}: {summary:#?} {now:#?}");
            assert_eq!(on(&disk, "C:"), source, "{at}");
            for line in &before {
                assert!(now.contains(line), "{at}");
            }
            for line in now.iter().filter(|line| line.contains(" = ")) {
                assert!(is_temp(line) || whole.contains(line), "half a file, {at}");
            }
            for line in now.iter().filter(|line| is_temp(line)) {
                let is_named = |temp: &PathBuf| line.starts_with(&*temp.to_string_lossy());
                assert!(summary.left_behind.iter().any(is_named), "{at}");
            }
            let is_told = !summary.failed.is_empty() || summary.is_cancelled;
            assert!(is_told || now == whole, "silent, {at}");
        }
    }
}

#[test]
fn trying_again_after_a_full_drive_finishes_the_job() {
    retry_everywhere(tree);
    retry_everywhere(tree_in_place);
}

fn retry_everywhere(tree: fn() -> FakeDisk) {
    let undisturbed = tree();
    copy_safely(&undisturbed, &TOP, r"D:\to");
    for n in 1..=undisturbed.calls().len() {
        let disk = tree();
        disk.fail_at(n, Fault::Error(OpError::DiskFull));
        let (summary, _) = copy_safely(&disk, &TOP, r"D:\to");
        assert_eq!(summary.failed, [], "call {n}");
        assert_eq!(disk.tree(), undisturbed.tree(), "call {n}");
    }
}

#[test]
fn a_file_that_appears_late_is_not_overwritten() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a.txt", "new");
    disk.folder(r"D:\to");
    let late = disk.clone();
    disk.before("rename", move || late.file(r"D:\to\a.txt", "late"));
    let (summary, asked) = copy_safely(&disk, &[r"C:\a.txt"], r"D:\to");
    assert!(
        matches!(&asked[..], [Question::SameName { .. }]),
        "{asked:?}"
    );
    assert_eq!(
        on(&disk, "D:"),
        [r"D:\to\a (2).txt = new", r"D:\to\a.txt = late"]
    );
    assert_eq!(summary.added, paths(&[r"D:\to\a (2).txt"]));
}

#[test]
fn small_files_go_right_to_their_name() {
    let disk = tree_in_place();
    let (summary, asked) = copy_safely(&disk, &TOP, r"D:\to");
    let usual = tree();
    let (usual_summary, usual_asked) = copy_safely(&usual, &TOP, r"D:\to");
    assert_eq!(disk.tree(), usual.tree());
    assert_eq!(summary.added, usual_summary.added);
    assert_eq!(asked.len(), usual_asked.len());
    // Only the link still needs another name first.
    let renames = |disk: &FakeDisk| {
        let calls = disk.calls();
        calls
            .iter()
            .filter(|call| call.starts_with("rename"))
            .count()
    };
    assert_eq!((renames(&disk), renames(&usual)), (1, 8));
}

#[test]
fn only_a_plain_copy_goes_right_to_its_name() {
    // On a drive that can be pulled out, to replace something, and for a move, which
    // erases the original.
    for case in 0..3 {
        let disk = FakeDisk::new();
        disk.allow_in_place();
        disk.file(r"C:\a", "new");
        disk.folder(r"D:\to");
        let mut request = copy(&[r"C:\a"], r"D:\to");
        match case {
            0 => disk.set_volume("D:", |volume| volume.media = Media::Unknown),
            1 => disk.file(r"D:\to\a", "old"),
            _ => {
                request = Request::Move {
                    items: paths(&[r"C:\a"]),
                    to: r"D:\to".into(),
                }
            }
        }
        let person = FakePerson::new(|_| Reply::Replace);
        run(&request, &disk, &disk, &person, &Control::default());
        assert_eq!(on(&disk, "D:"), [r"D:\to\a = new"]);
        let is_in_place = |call: &String| call.starts_with("copy_in_place");
        assert!(!disk.calls().iter().any(is_in_place), "{case}");
    }
}

#[test]
fn files_of_one_name_wait_for_each_other() {
    for seed in 0..200 {
        let disk = FakeDisk::new();
        disk.allow_in_place();
        for folder in ["a", "b", "c", "d"] {
            disk.file(&format!(r"C:\{folder}\same"), folder);
        }
        disk.folder(r"D:\to");
        disk.set_volume("C:", |volume| volume.media = Media::Solid);
        disk.shake(seed);
        let items = [r"C:\a\same", r"C:\b\SAME", r"C:\c\same", r"C:\d\same"];
        let (summary, asked) = copy_safely(&disk, &items, r"D:\to");
        assert_eq!(summary.failed, [], "{seed}");
        assert_eq!(asked, [], "{seed}");
        let tree = on(&disk, "D:");
        for content in ["a", "b", "c", "d"] {
            let end = format!(" = {content}");
            let copies = tree.iter().filter(|line| line.ends_with(&end));
            assert_eq!(copies.count(), 1, "{seed}: {tree:?}");
        }
    }
}

#[test]
fn a_late_file_is_not_overwritten_in_place_either() {
    let disk = FakeDisk::new();
    disk.allow_in_place();
    disk.file(r"C:\a.txt", "new");
    disk.folder(r"D:\to");
    let late = disk.clone();
    disk.before("copy_in_place", move || late.file(r"D:\to\a.txt", "late"));
    let (_, asked) = copy_safely(&disk, &[r"C:\a.txt"], r"D:\to");
    assert_eq!(asked.len(), 1);
    assert_eq!(
        on(&disk, "D:"),
        [r"D:\to\a (2).txt = new", r"D:\to\a.txt = late"]
    );
}

#[test]
fn replace_asks_again_when_the_target_changed() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a.txt", "new");
    disk.file(r"D:\to\a.txt", "old");
    let other = disk.clone();
    let person = FakePerson::new(move |_| {
        // Somebody saves the file while the person thinks about the first question.
        if other.tree().contains(&r"D:\to\a.txt = old".to_owned()) {
            other.file(r"D:\to\a.txt", "old, but saved again");
            Reply::Replace
        } else {
            Reply::Skip
        }
    });
    let control = Control::default();
    let request = copy(&[r"C:\a.txt"], r"D:\to");
    let summary = run(&request, &disk, &disk, &person, &control);
    assert_eq!(person.asked().len(), 2);
    assert_eq!(on(&disk, "D:"), [r"D:\to\a.txt = old, but saved again"]);
    assert_eq!((summary.done, summary.skipped), (0, 1));
}

#[test]
fn replacing_puts_the_new_content_there() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a.txt", "new");
    disk.file(r"D:\to\a.txt", "old");
    let person = FakePerson::new(|_| Reply::Replace);
    let request = copy(&[r"C:\a.txt"], r"D:\to");
    run(&request, &disk, &disk, &person, &Control::default());
    assert_eq!(on(&disk, "D:"), [r"D:\to\a.txt = new"]);
}

#[test]
fn names_that_differ_only_in_case_clash() {
    let disk = FakeDisk::new();
    disk.tell_case_apart("C:");
    disk.file(r"C:\from\A.txt", "large");
    disk.file(r"C:\from\a.txt", "small");
    disk.folder(r"D:\to");
    let (_, asked) = copy_safely(&disk, &[r"C:\from"], r"D:\to");
    // Both are new, so there is nothing to decide.
    assert_eq!(asked, []);
    assert_eq!(
        on(&disk, "D:"),
        [r"D:\to\from\A.txt = large", r"D:\to\from\a (2).txt = small"]
    );
}

#[test]
fn a_folder_cannot_go_into_itself() {
    let ways = [r"C:\a", r"C:\a\b\c", r"C:\junction", r"C:\junction\b"];
    for to in ways {
        for has_ids in [true, false] {
            let disk = FakeDisk::new();
            disk.file(r"C:\a\b\c\file", "content");
            disk.link(r"C:\junction", r"C:\a\b");
            disk.folder(r"C:\a\b\b");
            if !has_ids {
                disk.give_no_ids("C:");
            }
            let before = disk.tree();
            let (summary, _) = copy_safely(&disk, &[r"C:\A"], to);
            let error = summary.failed.first().map(|failure| failure.error);
            assert_eq!(error, Some(OpError::IntoItself), "{to}, ids: {has_ids}");
            assert_eq!(disk.tree(), before);
        }
    }
}

#[test]
fn a_second_letter_for_the_same_drive_hides_nothing() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a\b\file", "content");
    disk.give_second_letter("S:", "C:");
    let before = disk.tree();
    let (summary, _) = copy_safely(&disk, &[r"C:\a"], r"S:\a\b");
    assert_eq!(summary.failed[0].error, OpError::IntoItself);
    assert_eq!(disk.tree(), before);
}

#[test]
fn a_link_is_copied_as_a_link() {
    let disk = FakeDisk::new();
    disk.file(r"C:\target\file", "content");
    disk.link(r"C:\link", r"C:\target");
    disk.folder(r"D:\to");
    copy_safely(&disk, &[r"C:\link"], r"D:\to");
    assert_eq!(on(&disk, "D:"), [r"D:\to\link -> C:\target"]);
}

#[test]
fn a_copy_into_the_same_folder_gets_a_number() {
    let disk = FakeDisk::new();
    disk.file(r"C:\in\a.txt", "content");
    disk.file(r"C:\in\a (2).txt", "second");
    disk.file(r"C:\in\v1.0\inner", "inner");
    disk.link(r"C:\way", r"C:\in");
    let items = [r"C:\in\a.txt", r"C:\in\v1.0"];
    let (summary, asked) = copy_safely(&disk, &items, r"C:\way");
    assert_eq!(asked, []);
    assert_eq!(
        disk.tree(),
        [
            r"C:\in\a (2).txt = second",
            r"C:\in\a (3).txt = content",
            r"C:\in\a.txt = content",
            r"C:\in\v1.0 (2)\inner = inner",
            r"C:\in\v1.0\inner = inner",
            r"C:\way -> C:\in",
        ]
    );
    let added = [r"C:\way\a (3).txt", r"C:\way\v1.0 (2)"];
    assert_eq!(summary.added, paths(&added));
}

#[test]
fn a_file_over_a_folder_can_only_be_skipped_or_kept_beside() {
    let disk = FakeDisk::new();
    disk.file(r"C:\name", "a file");
    disk.file(r"D:\to\name\inner", "in a folder");
    // An answer that the question does not offer must not destroy anything.
    let person = FakePerson::new(|question| {
        assert_eq!(
            question.replies(),
            [Reply::KeepBoth, Reply::Skip, Reply::Cancel]
        );
        Reply::Replace
    });
    let control = Control::default();
    let request = copy(&[r"C:\name"], r"D:\to");
    let summary = run(&request, &disk, &disk, &person, &control);
    assert!(summary.is_cancelled);
    assert_eq!(on(&disk, "D:"), [r"D:\to\name\inner = in a folder"]);
}

#[test]
fn too_little_space_asks_before_the_first_write() {
    let disk = tree();
    disk.set_volume("D:", |volume| volume.free = 10);
    let before = disk.tree();
    let (summary, asked) = copy_safely(&disk, &TOP, r"D:\to");
    assert_eq!(
        asked,
        [Question::NoSpace {
            needed: 84,
            free: 10
        }]
    );
    assert_eq!(disk.tree(), before);
    assert!(summary.is_cancelled);
    let calls = disk.calls();
    let writes = ["copy", "make_folder", "rename"];
    let is_write = |call: &String| writes.iter().any(|write| call.starts_with(write));
    assert!(!calls.iter().any(is_write), "{calls:?}");
}

#[test]
fn a_file_too_large_for_the_disk_is_refused_before_writing() {
    let disk = FakeDisk::new();
    disk.file(r"C:\large", "0123456789");
    disk.file(r"C:\small", "0");
    disk.folder(r"D:\to");
    disk.set_volume("D:", |volume| volume.largest_file = 9);
    let (summary, _) = copy_safely(&disk, &[r"C:\large", r"C:\small"], r"D:\to");
    assert_eq!(summary.failed.len(), 1);
    assert_eq!(summary.failed[0].error, OpError::TooLarge);
    assert_eq!(on(&disk, "D:"), [r"D:\to\small = 0"]);
    assert!(!disk.calls().contains(&"copy large".to_owned()));
}

#[test]
fn a_copy_counts_what_the_drive_cannot_keep() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    disk.add_stream(r"C:\a");
    disk.file(r"C:\b", "content");
    disk.folder(r"D:\to");
    disk.set_volume("D:", |volume| volume.keeps_streams = false);
    let (summary, asked) = copy_safely(&disk, &[r"C:\a", r"C:\b"], r"D:\to");
    assert_eq!(asked, []);
    assert_eq!((summary.done, summary.lost_streams), (2, 1));
}

#[test]
fn the_failed_things_can_be_tried_again() {
    let disk = tree();
    disk.lock(r"C:\from\g.txt");
    disk.lock(r"C:\from\one\two\e.txt");
    let request = copy(&TOP, r"D:\to");
    let person = FakePerson::new(|question| question.replies()[0]);
    let summary = run(&request, &disk, &disk, &person, &Control::default());
    assert_eq!(summary.failed.len(), 2, "{summary:#?}");
    disk.unlock();
    for again in summary.again(&request) {
        let summary = run(&again, &disk, &disk, &person, &Control::default());
        assert_eq!(summary.failed, []);
    }
    let undisturbed = tree();
    copy_safely(&undisturbed, &TOP, r"D:\to");
    assert_eq!(disk.tree(), undisturbed.tree());
}

#[test]
fn only_the_person_stops_a_job() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    disk.file(r"C:\b", "content");
    disk.folder(r"D:\to");
    let person = FakePerson::new(|question| panic!("{question:?}"));
    let request = copy(&[r"C:\a", r"C:\b"], r"D:\to");
    let undisturbed = FakeDisk::new();
    undisturbed.file(r"C:\a", "content");
    undisturbed.file(r"C:\b", "content");
    undisturbed.folder(r"D:\to");
    let control = Control::default();
    run(&request, &undisturbed, &undisturbed, &person, &control);
    let calls = undisturbed.calls();
    let n = calls.iter().position(|call| call == "copy half a").unwrap();
    // Some driver gives up and calls that a stop.
    disk.fail_at(n + 1, Fault::Error(OpError::Stopped));
    let summary = run(&request, &disk, &disk, &person, &Control::default());
    assert_eq!((summary.done, summary.is_cancelled), (1, false));
    assert_eq!(summary.failed.len(), 1);
    assert_eq!(summary.failed[0].item, PathBuf::from(r"C:\a"));
}
