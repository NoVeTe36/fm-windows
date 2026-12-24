//! What moving promises, on drives that fail at every step.

use std::path::PathBuf;
use std::sync::Arc;

use fm_engine::ops::{Answer, Ask, Control, OpError, Question, Reply, Request, Summary, run};
use fm_testkit::{FakeDisk, FakePerson, Fault};

fn paths(paths: &[&str]) -> Vec<PathBuf> {
    paths.iter().map(PathBuf::from).collect()
}

fn request(items: &[&str], to: &str) -> Request {
    Request::Move {
        items: paths(items),
        to: to.into(),
    }
}

/// Runs a move and gives each question the first answer it offers.
fn move_safely(disk: &FakeDisk, items: &[&str], to: &str) -> (Summary, Vec<Question>) {
    let person = FakePerson::new(|question| question.replies()[0]);
    let control = Control::default();
    let summary = run(&request(items, to), disk, disk, &person, &control);
    (summary, person.asked())
}

const FILES: [(&str, &str); 7] = [
    ("a.txt", "content of a"),
    ("b.txt", "content of b"),
    (r"one\c.txt", "content of c"),
    (r"one\d.txt", "content of d"),
    (r"one\two\e.txt", "content of e"),
    (r"one\two\f.txt", "content of f"),
    ("g.txt", "content of g"),
];

/// Twelve things, with a link, folders in folders and names that are taken.
fn tree(to: &str) -> FakeDisk {
    let disk = FakeDisk::new();
    for (name, content) in FILES {
        disk.file(&format!(r"C:\from\{name}"), content);
    }
    disk.folder(r"C:\from\one\two\empty");
    disk.link(r"C:\from\one\link", r"C:\elsewhere");
    disk.file(r"C:\elsewhere\kept.txt", "not to be touched");
    disk.file(&format!(r"{to}\one\c.txt"), "already there");
    disk.file(&format!(r"{to}\b.txt"), "there before");
    disk
}

const TOP: [&str; 4] = [
    r"C:\from\a.txt",
    r"C:\from\b.txt",
    r"C:\from\one",
    r"C:\from\g.txt",
];

fn arrived(to: &str) -> Vec<String> {
    let mut lines = vec![
        r"C:\elsewhere\kept.txt = not to be touched".to_owned(),
        r"C:\from\".to_owned(),
    ];
    let inside = [
        r"a.txt = content of a",
        r"b (2).txt = content of b",
        r"b.txt = there before",
        r"g.txt = content of g",
        r"one\c (2).txt = content of c",
        r"one\c.txt = already there",
        r"one\d.txt = content of d",
        r"one\link -> C:\elsewhere",
        r"one\two\e.txt = content of e",
        r"one\two\empty\",
        r"one\two\f.txt = content of f",
    ];
    lines.extend(inside.map(|line| format!(r"{to}\{line}")));
    lines.sort();
    lines
}

/// To another drive, and to another folder on the same one.
const PLACES: [&str; 2] = [r"D:\to", r"C:\to"];

#[test]
fn a_tree_moves_whole() {
    for to in PLACES {
        let disk = tree(to);
        let (summary, asked) = move_safely(&disk, &TOP, to);
        assert_eq!(disk.tree(), arrived(to));
        assert_eq!(summary.failed, []);
        assert_eq!(asked.len(), 3, "{asked:?}");
        let added = ["a.txt", "b (2).txt", "one", "g.txt"];
        let added: Vec<_> = added
            .iter()
            .map(|name| PathBuf::from(to).join(name))
            .collect();
        let mut got = summary.added.clone();
        got.sort();
        let mut expected = added;
        expected.sort();
        assert_eq!(got, expected);
    }
}

#[test]
fn every_file_is_whole_somewhere() {
    for to in PLACES {
        let undisturbed = tree(to);
        move_safely(&undisturbed, &TOP, to);
        let calls = undisturbed.calls().len();
        assert!(calls > 20, "{calls}");
        let allowed = [tree(to).tree(), arrived(to)].concat();
        for n in 1..=calls {
            for kind in 0..5 {
                let disk = tree(to);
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
                let summary = run(&request(&TOP, to), &disk, &disk, &person, &control);
                let now = disk.tree();
                let at = format!("to {to}, call {n}, fault {kind}: {summary:#?} {now:#?}");
                for (name, content) in FILES {
                    let is_there = |line: &String| {
                        line.ends_with(&format!("= {content}")) && !line.contains(r"\~fm-")
                    };
                    assert!(now.iter().any(is_there), "{name} is lost, {at}");
                }
                for kept in ["there before", "already there", "not to be touched"] {
                    let is_kept = |line: &String| line.ends_with(&format!("= {kept}"));
                    assert!(now.iter().any(is_kept), "{kept}, {at}");
                }
                for line in now.iter().filter(|line| line.contains(" = ")) {
                    assert!(
                        line.contains(r"\~fm-") || allowed.contains(line),
                        "half a file, {at}"
                    );
                }
                let is_told = !summary.failed.is_empty() || summary.is_cancelled;
                assert!(is_told || now == arrived(to), "silent, {at}");
            }
        }
    }
}

#[test]
fn trying_again_after_a_lost_drive_finishes_the_job() {
    for to in PLACES {
        let undisturbed = tree(to);
        move_safely(&undisturbed, &TOP, to);
        for n in 1..=undisturbed.calls().len() {
            let disk = tree(to);
            disk.fail_at(n, Fault::Error(OpError::Disconnected));
            let (summary, _) = move_safely(&disk, &TOP, to);
            assert_eq!(summary.failed, [], "to {to}, call {n}");
            assert_eq!(disk.tree(), arrived(to), "to {to}, call {n}");
        }
    }
}

#[test]
fn a_copy_that_came_out_short_is_not_trusted() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    disk.folder(r"D:\to");
    disk.cut_copies();
    let (summary, _) = move_safely(&disk, &[r"C:\a"], r"D:\to");
    assert_eq!(summary.failed[0].error, OpError::Changed);
    assert_eq!(disk.tree(), [r"C:\a = content", r"D:\to\"]);
}

#[test]
fn a_file_that_became_a_link_is_left_alone() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    disk.folder(r"D:\to");
    let other = disk.clone();
    disk.before("copy", move || {
        other.take(r"C:\a");
        other.link(r"C:\a", r"C:\elsewhere");
    });
    let (summary, _) = move_safely(&disk, &[r"C:\a"], r"D:\to");
    assert_eq!(summary.failed[0].error, OpError::Changed);
    assert_eq!(disk.tree(), [r"C:\a -> C:\elsewhere", r"D:\to\"]);
}

#[test]
fn a_source_that_stays_is_told_once() {
    let tree = || {
        let disk = FakeDisk::new();
        disk.file(r"C:\from\inner\a", "content");
        disk.folder(r"D:\to");
        disk
    };
    let undisturbed = tree();
    move_safely(&undisturbed, &[r"C:\from"], r"D:\to");
    let calls = undisturbed.calls();
    let n = calls.iter().position(|call| call == "remove_source a");
    let disk = tree();
    disk.fail_at(n.unwrap() + 1, Fault::Error(OpError::AccessDenied));
    let (summary, _) = move_safely(&disk, &[r"C:\from"], r"D:\to");
    assert_eq!(summary.failed.len(), 1, "{summary:?}");
    // Trying again would copy it once more, so that is not on offer.
    assert_eq!(summary.again(&request(&[r"C:\from"], r"D:\to")), []);
    assert_eq!(
        disk.tree(),
        [
            r"C:\from\inner\a = content",
            r"D:\to\from\inner\a = content"
        ]
    );
}

#[test]
fn the_source_goes_last() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    disk.folder(r"D:\to");
    move_safely(&disk, &[r"C:\a"], r"D:\to");
    let calls = disk.calls();
    let steps = ["copy a", "flush a", "rename a", "remove_source a"];
    let steps: Vec<_> = calls
        .iter()
        .filter(|call| steps.contains(&call.as_str()))
        .collect();
    assert_eq!(steps, ["copy a", "flush a", "rename a", "remove_source a"]);
    assert_eq!(calls.last().map(String::as_str), Some("remove_source a"));
}

#[test]
fn a_move_on_the_same_drive_copies_nothing() {
    let disk = FakeDisk::new();
    disk.file(r"C:\folder\a", "content");
    disk.folder(r"C:\to");
    move_safely(&disk, &[r"C:\folder"], r"C:\to");
    assert_eq!(disk.tree(), [r"C:\to\folder\a = content"]);
    let is_copy = |call: &String| call.starts_with("copy");
    assert!(!disk.calls().iter().any(is_copy));
}

#[test]
fn a_listing_that_lags_behind_does_not_matter() {
    for to in PLACES {
        let disk = tree(to);
        disk.list_late();
        let (_, asked) = move_safely(&disk, &TOP, to);
        assert_eq!(disk.tree(), arrived(to));
        assert_eq!(asked.len(), 3, "{asked:?}");
    }
}

#[test]
fn a_drive_without_numbers_moves_too() {
    for to in PLACES {
        let disk = tree(to);
        disk.give_no_ids("C:");
        disk.give_no_ids("D:");
        move_safely(&disk, &TOP, to);
        assert_eq!(disk.tree(), arrived(to));
    }
}

#[test]
fn streams_that_would_be_lost_are_asked_about() {
    let disk = FakeDisk::new();
    disk.file(r"C:\from\a", "content of a");
    disk.add_stream(r"C:\from\a");
    disk.file(r"C:\from\b", "content of b");
    disk.folder(r"D:\to");
    disk.set_volume("D:", |volume| volume.keeps_streams = false);
    let (summary, asked) = move_safely(&disk, &[r"C:\from"], r"D:\to");
    let item = r"C:\from\a".into();
    assert_eq!(asked, [Question::LosesStreams { item }]);
    assert_eq!(
        disk.tree(),
        [r"C:\from\a = content of a", r"D:\to\from\b = content of b"]
    );
    assert_eq!((summary.done, summary.skipped), (1, 1));

    let person = FakePerson::new(|_| Reply::GoOn);
    let again = request(&[r"C:\from\a"], r"D:\to\from");
    let summary = run(&again, &disk, &disk, &person, &Control::default());
    assert_eq!(summary.lost_streams, 1);
    assert!(
        disk.tree()
            .contains(&r"D:\to\from\a = content of a".to_owned())
    );
}

#[test]
fn a_skipped_file_keeps_its_folder() {
    for to in PLACES {
        let disk = tree(to);
        let person = FakePerson::new(|question| match question.replies()[0] {
            Reply::KeepBoth => Reply::Skip,
            reply => reply,
        });
        let summary = run(
            &request(&TOP, to),
            &disk,
            &disk,
            &person,
            &Control::default(),
        );
        assert_eq!(summary.skipped, 2);
        let left = disk.tree();
        let left: Vec<_> = left
            .iter()
            .filter(|line| line.contains(r"\from\"))
            .collect();
        assert_eq!(
            left,
            [
                r"C:\from\b.txt = content of b",
                r"C:\from\one\c.txt = content of c"
            ]
        );
    }
}

#[test]
fn a_move_to_where_it_is_does_nothing() {
    let disk = FakeDisk::new();
    disk.file(r"C:\in\a", "content");
    disk.link(r"C:\way", r"C:\in");
    for to in [r"C:\in", r"C:\way"] {
        let (summary, asked) = move_safely(&disk, &[r"C:\in\a"], to);
        assert_eq!(asked, []);
        assert_eq!(summary, Summary::default());
        assert_eq!(disk.tree(), [r"C:\in\a = content", r"C:\way -> C:\in"]);
    }
}

#[test]
fn a_file_that_nobody_may_read_from_stays() {
    let disk = FakeDisk::new();
    disk.file(r"C:\from\a", "content of a");
    disk.file(r"C:\from\b", "content of b");
    disk.folder(r"D:\to");
    disk.lock(r"C:\from\a");
    let (summary, _) = move_safely(&disk, &[r"C:\from"], r"D:\to");
    assert_eq!(summary.failed.len(), 1);
    assert_eq!(summary.failed[0].error, OpError::InUse);
    assert_eq!(
        disk.tree(),
        [r"C:\from\a = content of a", r"D:\to\from\b = content of b"]
    );
}

#[test]
fn renaming_and_new_folders_never_replace() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content of a");
    disk.file(r"C:\b", "content of b");
    let person = FakePerson::new(|question| panic!("{question:?}"));
    let go = |request| run(&request, &disk, &disk, &person, &Control::default());
    let rename = |name: &str| Request::Rename {
        item: r"C:\a".into(),
        name: name.into(),
    };
    let new_folder = |name: &str| Request::NewFolder {
        parent: r"C:\".into(),
        name: name.into(),
    };
    for (request, error) in [
        (rename("b"), OpError::Exists),
        (rename("B"), OpError::Exists),
        (rename("con"), OpError::NameNotAllowed),
        (rename(r"x\y"), OpError::NameNotAllowed),
        (new_folder("b"), OpError::Exists),
        (new_folder("c."), OpError::NameNotAllowed),
    ] {
        let failed = go(request).failed;
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].error, error);
    }
    assert_eq!(
        disk.tree(),
        [r"C:\a = content of a", r"C:\b = content of b"]
    );

    // Only the case changes.
    assert_eq!(go(rename("A")).added, paths(&[r"C:\A"]));
    assert_eq!(go(new_folder("c")).added, paths(&[r"C:\c"]));
    assert_eq!(
        disk.tree(),
        [r"C:\A = content of a", r"C:\b = content of b", r"C:\c\"]
    );
}

/// Says once for all to replace.
struct ReplaceAll;

impl Ask for ReplaceAll {
    fn ask(&self, _: Question) -> Answer {
        Answer {
            reply: Reply::Replace,
            for_all: true,
        }
    }
}

#[test]
fn what_just_arrived_is_not_replaced() {
    // By number, and by path where there are no numbers.
    for has_ids in [true, false] {
        for to in PLACES {
            let disk = FakeDisk::new();
            if !has_ids {
                disk.give_no_ids("C:");
                disk.give_no_ids("D:");
            }
            disk.file(r"C:\q", "new q");
            disk.file(r"C:\x\a.txt", "from x");
            disk.file(r"C:\y\A.txt", "from y");
            disk.file(&format!(r"{to}\q"), "old q");
            let items = [r"C:\q", r"C:\x\a.txt", r"C:\y\A.txt"];
            let control = Control::default();
            let summary = run(&request(&items, to), &disk, &disk, &ReplaceAll, &control);
            assert_eq!(summary.failed, []);
            let tree = disk.tree();
            for content in ["new q", "from x", "from y"] {
                let is_there = |line: &String| line.starts_with(to) && line.ends_with(content);
                assert!(tree.iter().any(is_there), "{content}: {tree:?}");
            }
        }
    }
}

#[test]
fn a_folder_with_streams_is_asked_about() {
    for reply in [Reply::Skip, Reply::GoOn] {
        let disk = FakeDisk::new();
        disk.file(r"C:\from\inner\a", "content");
        disk.add_stream(r"C:\from\inner");
        disk.folder(r"D:\to");
        let person = FakePerson::new(move |_| reply);
        let request = request(&[r"C:\from"], r"D:\to");
        let summary = run(&request, &disk, &disk, &person, &Control::default());
        let item = r"C:\from\inner".into();
        assert_eq!(person.asked(), [Question::LosesStreams { item }]);
        if reply == Reply::Skip {
            assert_eq!(summary.skipped, 1);
            assert_eq!(disk.tree(), [r"C:\from\inner\a = content", r"D:\to\from\"]);
        } else {
            assert_eq!(summary.lost_streams, 1);
            assert_eq!(disk.tree(), [r"D:\to\from\inner\a = content"]);
        }
    }
}

#[test]
fn a_source_on_a_drive_that_stays_away_is_told() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    disk.folder(r"D:\to");
    let lost = disk.clone();
    disk.before("remove_source", move || lost.unplug(true));
    let person = FakePerson::new(|_| Reply::Cancel);
    let request = request(&[r"C:\a"], r"D:\to");
    let summary = run(&request, &disk, &disk, &person, &Control::default());
    disk.unplug(false);
    assert_eq!(disk.tree(), [r"C:\a = content", r"D:\to\a = content"]);
    assert_eq!(summary.failed.len(), 1, "{summary:?}");
    assert_eq!(summary.failed[0].error, OpError::Disconnected);
}
