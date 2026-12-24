//! Changing real files on the machine that runs the tests. Each test makes a folder of its
//! own and removes only that.

#![expect(clippy::unwrap_used, reason = "a test may stop at the first surprise")]

use std::ffi::OsString;
use std::fs::{self, FileTimes, OpenOptions};
use std::ops::ControlFlow;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{FileTimesExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Barrier, Mutex};

use fm_engine::ops::{
    Answer, Ask, Control, Disk, Facts, IfThere, Kind, OpError, Question, RecycleBin, Recycled,
    Reply, Request, Summary, run,
};
use fm_win::WindowsDisk;

/// A folder that disappears with the test, also when the test fails.
struct TempFolder(PathBuf);

impl TempFolder {
    fn new(name: &str) -> Self {
        Self::on(&std::env::temp_dir(), name)
    }

    fn on(parent: &Path, name: &str) -> Self {
        let path = parent.join(format!("fm-win-disk-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// The path in the form that skips Windows' own clean-up of names.
    fn verbatim(&self) -> PathBuf {
        PathBuf::from(format!(r"\\?\{}", self.0.display()))
    }

    fn file(&self, name: &str, content: &str) -> PathBuf {
        fs::write(self.verbatim().join(name), content).unwrap();
        self.join(name)
    }

    fn folder(&self, name: &str) -> PathBuf {
        fs::create_dir(self.verbatim().join(name)).unwrap();
        self.join(name)
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(self.verbatim()).unwrap();
        let name = |entry: fs::DirEntry| entry.file_name().to_string_lossy().into_owned();
        let mut names: Vec<_> = entries.map(|entry| name(entry.unwrap())).collect();
        names.sort();
        names
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.verbatim());
    }
}

const DISK: WindowsDisk = WindowsDisk;

fn go_on(_: u64) -> ControlFlow<()> {
    ControlFlow::Continue(())
}

fn cmd(arguments: &[&str]) {
    let output = Command::new("cmd").arg("/c").args(arguments).output();
    let output = output.unwrap();
    assert!(output.status.success(), "{arguments:?}: {output:?}");
}

fn children(folder: &Path) -> Vec<(String, Facts)> {
    let mut found = Vec::new();
    let expected = DISK.facts(folder).unwrap();
    DISK.children(folder, &expected, &mut |name, facts| {
        found.push((name.to_string_lossy().into_owned(), facts));
        ControlFlow::Continue(())
    })
    .unwrap();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Neither has a bin nor lets anything happen unasked.
struct Always(Reply);

impl Ask for Always {
    fn ask(&self, _: Question) -> Answer {
        Answer {
            reply: self.0,
            for_all: false,
        }
    }
}

impl RecycleBin for Always {
    fn recycle(
        &self,
        _: &[PathBuf],
        _: &fm_engine::Stop,
        _: &mut dyn FnMut(usize, Recycled),
    ) -> Result<(), OpError> {
        Err(OpError::NotSupported)
    }
}

fn go(request: &Request, reply: Reply) -> Summary {
    let person = Always(reply);
    run(request, &DISK, &person, &person, &Control::default())
}

#[test]
fn a_copy_is_like_its_source() {
    let folder = TempFolder::new("copy");
    let from = folder.file("tệp.txt", "content");
    fs::write(folder.join("tệp.txt:extra"), "beside").unwrap();
    let file = OpenOptions::new().write(true).open(&from).unwrap();
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let made = time - std::time::Duration::from_secs(1000);
    file.set_times(FileTimes::new().set_modified(time).set_created(made))
        .unwrap();
    drop(file);
    let mut permissions = fs::metadata(&from).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&from, permissions).unwrap();

    let to = folder.join("copy");
    let mut bytes = 0;
    let mut copied = DISK
        .copy(&from, &to, &mut |more| {
            bytes += more;
            ControlFlow::Continue(())
        })
        .unwrap();
    // Also for a file that nobody may write to.
    copied.flush().unwrap();
    assert_eq!(copied.written().size, 7);
    assert_eq!(copied.written().modified, copied.source().modified);
    drop(copied);

    assert_eq!(bytes, 7);
    assert_eq!(fs::read_to_string(&to).unwrap(), "content");
    assert_eq!(
        fs::read_to_string(folder.join("copy:extra")).unwrap(),
        "beside"
    );
    let metadata = fs::metadata(&to).unwrap();
    assert_eq!(metadata.modified().unwrap(), time);
    assert_eq!(metadata.created().unwrap(), made);
    assert!(metadata.permissions().readonly());
    assert!(fs::metadata(&from).unwrap().permissions().readonly());
}

#[test]
fn a_small_and_a_large_copy_keep_the_same() {
    let folder = TempFolder::new("sizes");
    for (name, size) in [("empty", 0), ("small", 5000), ("large", 3 * 1024 * 1024)] {
        let from = folder.join(name);
        fs::write(&from, vec![7; size]).unwrap();
        cmd(&["attrib", "+h", "+s", "+r", from.to_str().unwrap()]);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let to = folder.join(&format!("{name}-copy"));
        let mut bytes = 0;
        let copied = DISK.copy(&from, &to, &mut |more| {
            bytes += more;
            ControlFlow::Continue(())
        });
        let mut copied = copied.unwrap();
        copied.flush().unwrap();
        drop(copied);
        assert_eq!(bytes, size as u64, "{name}");
        assert!(fs::read(&to).unwrap() == vec![7; size], "{name}");
        let (from, to) = (fs::metadata(from).unwrap(), fs::metadata(to).unwrap());
        assert_eq!(from.file_attributes(), to.file_attributes(), "{name}");
        assert_eq!(from.last_write_time(), to.last_write_time(), "{name}");
        assert_eq!(from.creation_time(), to.creation_time(), "{name}");
    }
}

#[test]
fn a_copy_never_overwrites() {
    let folder = TempFolder::new("no-overwrite");
    let from = folder.file("from", "new");
    let to = folder.file("to", "old");
    let copied = DISK.copy(&from, &to, &mut go_on);
    assert_eq!(copied.err(), Some(OpError::Exists));
    assert_eq!(fs::read_to_string(&to).unwrap(), "old");
}

#[test]
fn a_copy_that_is_stopped_says_so() {
    let folder = TempFolder::new("stop");
    let from = folder.join("large");
    fs::write(&from, vec![7; 20 * 1024 * 1024]).unwrap();
    let to = folder.join("to");
    let mut calls = 0;
    let copied = DISK.copy(&from, &to, &mut |_| {
        calls += 1;
        ControlFlow::Break(())
    });
    assert_eq!(copied.err(), Some(OpError::Stopped));
    assert_eq!(calls, 1);
}

#[test]
fn a_copy_in_place_is_like_its_source() {
    let folder = TempFolder::new("in-place");
    for (name, size) in [("empty", 0), ("small", 5000)] {
        let from = folder.join(name);
        fs::write(&from, vec![7; size]).unwrap();
        cmd(&["attrib", "+h", "+s", "+r", from.to_str().unwrap()]);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let to = folder.join(&format!("{name}-copy"));
        let written = DISK.copy_in_place(&from, &to).unwrap().unwrap();
        assert_eq!(written, DISK.facts(&to).unwrap(), "{name}");
        assert!(fs::read(&to).unwrap() == vec![7; size], "{name}");
        let (from, to) = (fs::metadata(from).unwrap(), fs::metadata(to).unwrap());
        assert_eq!(from.file_attributes(), to.file_attributes(), "{name}");
        assert_eq!(from.last_write_time(), to.last_write_time(), "{name}");
        assert_eq!(from.creation_time(), to.creation_time(), "{name}");
    }

    // Nothing is overwritten, and what needs more care is not even begun.
    let old = folder.file("old", "old");
    let copied = DISK.copy_in_place(&folder.join("small"), &old);
    assert_eq!(copied, Err(OpError::Exists));
    assert_eq!(fs::read_to_string(&old).unwrap(), "old");
    fs::write(folder.join("old:extra"), "beside").unwrap();
    assert_eq!(DISK.copy_in_place(&old, &folder.join("new")), Ok(None));
    assert!(!folder.join("new").exists());
}

#[test]
fn a_copy_does_not_go_where_a_link_leads() {
    let folder = TempFolder::new("led-away");
    let from = folder.file("from", "content");
    let link = folder.join("link");
    let nowhere = folder.join("nowhere");
    if std::os::windows::fs::symlink_file(&nowhere, &link).is_err() {
        // Not everybody may make one.
        return;
    }
    assert_eq!(DISK.copy_in_place(&from, &link), Err(OpError::Exists));
    assert_eq!(folder.names(), ["from", "link"]);
}

/// Set for the copy of this test program that gets killed.
const KILLED: &str = "FM_TEST_KILLED_IN";

/// Copies over and over until it is killed. Does nothing in an ordinary run.
#[test]
fn killed_while_copying() {
    let Some(folder) = std::env::var_os(KILLED).map(PathBuf::from) else {
        return;
    };
    for round in 0..1000 {
        let to = folder.join(format!("to{round}"));
        fs::create_dir(&to).unwrap();
        std::thread::scope(|scope| {
            for part in 0..4 {
                let (folder, to) = (&folder, &to);
                scope.spawn(move || {
                    for n in (part..200).step_by(4) {
                        let to = to.join(format!("{n}"));
                        let copied = DISK.copy_in_place(&folder.join("from"), &to);
                        assert!(copied.unwrap().is_some());
                    }
                });
            }
        });
    }
}

#[test]
fn a_killed_copy_leaves_no_part_of_a_file() {
    for round in 0..30 {
        let folder = TempFolder::new(&format!("killed{round}"));
        let content = vec![7; 200_000];
        fs::write(folder.join("from"), &content).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["killed_while_copying", "--exact"])
            .env(KILLED, &folder.0)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let start = std::time::Instant::now();
        while !folder.join("to1").exists() {
            assert!(start.elapsed().as_secs() < 30, "{:?}", child.try_wait());
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        std::thread::sleep(std::time::Duration::from_millis(round));
        child.kill().unwrap();
        child.wait().unwrap();
        let mut copies = 0;
        for to in folder.names().iter().filter(|name| *name != "from") {
            for copy in fs::read_dir(folder.join(to)).unwrap() {
                let copy = copy.unwrap().path();
                let found = fs::read(&copy).unwrap();
                assert!(found == content, "{copy:?}: {}", found.len());
                copies += 1;
            }
        }
        assert!(copies >= 200, "{copies}");
    }
}

#[test]
fn every_name_and_length_works() {
    let folder = TempFolder::new("names");
    let lone = OsString::from_wide(&[u16::from(b'x'), 0xD800]);
    let mut deep = folder.verbatim();
    while deep.as_os_str().len() < 400 {
        deep.push("n".repeat(60));
    }
    fs::create_dir_all(&deep).unwrap();
    let plain = deep.to_str().unwrap().trim_start_matches(r"\\?\");
    let mut names: Vec<OsString> = ["CON", "a.", "b ", "ệ"].map(OsString::from).to_vec();
    names.push(lone);
    for name in names {
        fs::write(deep.join(&name), "").unwrap();
        let from = Path::new(plain).join(&name);
        let to = Path::new(plain).join("copy.");
        drop(DISK.copy(&from, &to, &mut go_on).unwrap());
        let facts = DISK.facts(&to).unwrap();
        assert_eq!((facts.kind, facts.size), (Kind::File, 0));
        let moved = Path::new(plain).join("NUL");
        DISK.rename(&to, &facts, &moved, IfThere::Fail).unwrap();
        DISK.remove(&moved, &facts).unwrap();
        DISK.remove(&from, &DISK.facts(&from).unwrap()).unwrap();
    }
    assert_eq!(fs::read_dir(&deep).unwrap().count(), 0);
}

#[test]
fn a_listing_knows_what_a_file_knows() {
    let folder = TempFolder::new("listing");
    folder.file("a", "content");
    folder.folder("b");
    for (name, listed) in children(&folder.0) {
        let facts = DISK.facts(&folder.join(&name)).unwrap();
        assert_eq!(listed, facts, "{name}");
        assert!(facts.id.is_some());
        assert_eq!(facts.id.unwrap().volume, DISK.volume(&folder.0).unwrap().id);
    }
    assert_eq!(children(&folder.0).len(), 2);
    assert_eq!(children(&folder.join("b")), []);
    let missing = DISK.children(
        &folder.join("c"),
        &DISK.facts(&folder.0).unwrap(),
        &mut |_, _| ControlFlow::Continue(()),
    );
    assert_eq!(missing, Err(OpError::NotFound));
}

#[test]
fn another_folder_of_the_same_name_is_not_listed() {
    let folder = TempFolder::new("swapped");
    folder.folder("a");
    let expected = DISK.facts(&folder.join("a")).unwrap();
    fs::rename(folder.join("a"), folder.join("b")).unwrap();
    folder.folder("a");
    folder.file(r"a\new", "content");
    let listed = DISK.children(&folder.join("a"), &expected, &mut |name, _| {
        panic!("{name:?}")
    });
    assert_eq!(listed, Err(OpError::Changed));
}

#[test]
fn a_drive_that_is_gone_is_not_an_empty_place() {
    let is_free = |letter: &char| fs::metadata(format!(r"{letter}:\")).is_err();
    let letter = ('G'..='Z').rev().find(is_free).unwrap();
    let path = PathBuf::from(format!(r"{letter}:\folder\file"));
    assert_eq!(DISK.facts(&path), Err(OpError::Disconnected));
    assert_eq!(DISK.make_folder(&path), Err(OpError::Disconnected));
    let folder = TempFolder::new("gone");
    let from = folder.file("a", "content");
    let copied = DISK.copy(&from, &path, &mut go_on).err();
    assert_eq!(copied, Some(OpError::Disconnected));
}

#[test]
fn the_root_of_a_drive_is_a_place() {
    let folder = TempFolder::new("root");
    let root = folder.0.ancestors().last().unwrap();
    let there = DISK.volume(root).unwrap();
    assert_eq!(there.id, DISK.volume(&folder.0).unwrap().id);
    assert!(there.free > 0);
}

#[test]
fn rename_never_replaces_unasked() {
    let folder = TempFolder::new("race");
    for round in 0..50 {
        let to = folder.join("to");
        let names = ["one", "two"];
        for name in names {
            folder.file(name, name);
        }
        let start = Barrier::new(2);
        let results = std::thread::scope(|scope| {
            let threads = names.map(|name| {
                let (from, to, start) = (folder.join(name), &to, &start);
                scope.spawn(move || {
                    let facts = DISK.facts(&from).unwrap();
                    start.wait();
                    DISK.rename(&from, &facts, to, IfThere::Fail)
                })
            });
            threads.map(|thread| thread.join().unwrap())
        });
        let won = results.iter().position(Result::is_ok).unwrap();
        assert_eq!(results[1 - won], Err(OpError::Exists), "round {round}");
        assert_eq!(fs::read_to_string(&to).unwrap(), names[won]);
        fs::remove_file(&to).unwrap();
        fs::remove_file(folder.join(names[1 - won])).unwrap();
    }
}

#[test]
fn replacing_takes_only_the_file_that_was_meant() {
    let folder = TempFolder::new("replace");
    let from = folder.file("from", "new");
    let to = folder.file("to", "old");
    let ours = DISK.facts(&from).unwrap();
    let theirs = DISK.facts(&to).unwrap();

    fs::remove_file(&to).unwrap();
    let gone = DISK.rename(&from, &ours, &to, IfThere::Replace(theirs));
    assert_eq!(gone, Err(OpError::Changed));

    folder.file("to", "another");
    let other = DISK.rename(&from, &ours, &to, IfThere::Replace(theirs));
    assert_eq!(other, Err(OpError::Changed));
    assert_eq!(fs::read_to_string(&to).unwrap(), "another");

    let theirs = DISK.facts(&to).unwrap();
    let writer = OpenOptions::new()
        .append(true)
        .share_mode(7)
        .open(&to)
        .unwrap();
    let in_use = DISK.rename(&from, &ours, &to, IfThere::Replace(theirs));
    assert_eq!(in_use, Err(OpError::InUse));
    drop(writer);

    DISK.rename(&from, &ours, &to, IfThere::Replace(theirs))
        .unwrap();
    assert_eq!(folder.names(), ["to"]);
    assert_eq!(fs::read_to_string(&to).unwrap(), "new");
}

#[test]
fn only_the_case_of_a_name_can_change() {
    let folder = TempFolder::new("case");
    let from = folder.file("name", "content");
    let facts = DISK.facts(&from).unwrap();
    DISK.rename(&from, &facts, &folder.join("NAME"), IfThere::Fail)
        .unwrap();
    assert_eq!(folder.names(), ["NAME"]);
}

#[test]
fn a_copy_gets_its_real_name_whoever_took_its_first_one() {
    let folder = TempFolder::new("real-name");
    let from = folder.file("from", "content");
    let to = folder.file("to", "old");
    let theirs = DISK.facts(&to).unwrap();
    let temp = folder.join("temp");
    let copied = DISK.copy(&from, &temp, &mut go_on).unwrap();
    fs::rename(&temp, folder.join("elsewhere")).unwrap();
    folder.file("temp", "another");

    assert_eq!(copied.rename(&to, IfThere::Fail), Err(OpError::Exists));
    assert_eq!(fs::read_to_string(&to).unwrap(), "old");
    copied.rename(&to, IfThere::Replace(theirs)).unwrap();
    drop(copied);
    assert_eq!(folder.names(), ["from", "temp", "to"]);
    assert_eq!(fs::read_to_string(&to).unwrap(), "content");
    assert_eq!(fs::read_to_string(&temp).unwrap(), "another");
}

#[test]
fn a_source_open_for_writing_is_not_moved() {
    let folder = TempFolder::new("writer");
    let from = folder.file("from", "content");
    let writer = OpenOptions::new()
        .append(true)
        .share_mode(7)
        .open(&from)
        .unwrap();
    let copied = DISK.copy(&from, &folder.join("to"), &mut go_on);
    assert_eq!(copied.err(), Some(OpError::InUse));
    drop(writer);
    assert_eq!(folder.names(), ["from"]);
}

#[test]
fn the_source_cannot_change_during_a_move() {
    let folder = TempFolder::new("lock");
    let from = folder.file("from", "content");
    let copied = DISK.copy(&from, &folder.join("to"), &mut go_on).unwrap();
    let writer = OpenOptions::new().append(true).share_mode(7).open(&from);
    assert_eq!(writer.unwrap_err().raw_os_error(), Some(32));
    // Reading is fine.
    assert_eq!(fs::read_to_string(&from).unwrap(), "content");
    copied.remove_source().unwrap();
    assert_eq!(folder.names(), ["to"]);
}

#[test]
fn a_source_that_was_swapped_is_not_erased() {
    let folder = TempFolder::new("swap");
    let from = folder.file("from", "content");
    let copied = DISK.copy(&from, &folder.join("to"), &mut go_on).unwrap();
    // The file moves away under the lock, and another one takes its name.
    fs::rename(&from, folder.join("moved")).unwrap();
    folder.file("from", "another");
    copied.remove_source().unwrap();
    assert_eq!(folder.names(), ["from", "to"]);
    assert_eq!(fs::read_to_string(&from).unwrap(), "another");
}

#[test]
fn a_read_only_source_can_be_moved() {
    let folder = TempFolder::new("read-only");
    let from = folder.file("from", "content");
    let mut permissions = fs::metadata(&from).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&from, permissions).unwrap();
    let mut copied = DISK.copy(&from, &folder.join("to"), &mut go_on).unwrap();
    copied.flush().unwrap();
    copied.remove_source().unwrap();
    assert_eq!(folder.names(), ["to"]);
    let to = folder.join("to");
    DISK.remove(&to, &DISK.facts(&to).unwrap()).unwrap();
    assert_eq!(folder.names(), [""; 0]);
}

#[test]
fn remove_refuses_another_file_of_the_same_name() {
    let folder = TempFolder::new("remove");
    let path = folder.file("name", "content");
    let facts = DISK.facts(&path).unwrap();
    fs::rename(&path, folder.join("kept")).unwrap();
    folder.file("name", "content");
    assert_eq!(DISK.remove(&path, &facts), Err(OpError::Changed));
    assert_eq!(folder.names(), ["kept", "name"]);
}

#[test]
fn a_full_folder_is_not_removed() {
    let folder = TempFolder::new("full");
    let inner = folder.folder("inner");
    folder.file(r"inner\file", "content");
    let facts = DISK.facts(&inner).unwrap();
    assert_eq!(DISK.remove(&inner, &facts), Err(OpError::NotEmpty));
    fs::remove_file(inner.join("file")).unwrap();
    DISK.remove(&inner, &facts).unwrap();
    assert_eq!(folder.names(), [""; 0]);
}

#[test]
fn a_junction_is_copied_and_removed_as_itself() {
    let folder = TempFolder::new("junction");
    let target = folder.folder("target");
    folder.file(r"target\kept", "content");
    let junction = folder.join("junction");
    cmd(&[
        "mklink",
        "/j",
        junction.to_str().unwrap(),
        target.to_str().unwrap(),
    ]);
    let facts = DISK.facts(&junction).unwrap();
    assert_eq!(facts.kind, Kind::Link);
    let before = fs::symlink_metadata(&junction).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_eq!(children(&folder.0)[0].1.kind, Kind::Link);
    // It is never entered, only followed when a person chose it as the place to go.
    let entered = DISK.children(&junction, &facts, &mut |_, _| ControlFlow::Continue(()));
    assert_eq!(entered, Err(OpError::Changed));
    let resolved = DISK.resolve(&junction).unwrap();
    assert_eq!(resolved, DISK.resolve(&target).unwrap());

    let copy = folder.join("copy");
    let copied = DISK.copy(&junction, &copy, &mut go_on).unwrap();
    assert_eq!(copied.written().kind, Kind::Link);
    let after = fs::symlink_metadata(&copy).unwrap();
    assert_eq!(after.last_write_time(), before.last_write_time());
    assert_eq!(after.creation_time(), before.creation_time());
    copied.remove_source().unwrap();
    assert_eq!(folder.names(), ["copy", "target"]);
    assert_eq!(fs::read_link(&copy).unwrap(), target);

    DISK.remove(&copy, &DISK.facts(&copy).unwrap()).unwrap();
    assert_eq!(folder.names(), ["target"]);
    assert_eq!(fs::read_to_string(target.join("kept")).unwrap(), "content");
}

#[test]
fn a_copied_folder_keeps_its_time_and_attributes() {
    let folder = TempFolder::new("folder");
    let from = folder.folder("from");
    cmd(&["attrib", "+h", "+s", from.to_str().unwrap()]);
    let to = folder.join("to");
    DISK.make_folder(&to).unwrap();
    assert_eq!(DISK.make_folder(&to), Err(OpError::Exists));
    std::thread::sleep(std::time::Duration::from_millis(20));
    DISK.finish_folder(&from, &to).unwrap();
    let (from, to) = (fs::metadata(from).unwrap(), fs::metadata(to).unwrap());
    assert_eq!(from.last_write_time(), to.last_write_time());
    assert_eq!(from.creation_time(), to.creation_time());
    assert_eq!(from.file_attributes(), to.file_attributes());
}

#[test]
fn only_streams_of_programs_count_as_extra() {
    let folder = TempFolder::new("streams");
    let path = folder.file("file", "content");
    assert_eq!(DISK.has_extra_streams(&path), Ok(false));
    fs::write(folder.join("file:Zone.Identifier"), "[ZoneTransfer]").unwrap();
    assert_eq!(DISK.has_extra_streams(&path), Ok(false));
    fs::write(folder.join("file:other"), "x").unwrap();
    assert_eq!(DISK.has_extra_streams(&path), Ok(true));
    let inner = folder.folder("inner");
    assert_eq!(DISK.has_extra_streams(&inner), Ok(false));
    fs::write(folder.join("inner:other"), "x").unwrap();
    assert_eq!(DISK.has_extra_streams(&inner), Ok(true));
    let missing = DISK.has_extra_streams(&folder.join("missing"));
    assert_eq!(missing, Err(OpError::NotFound));
}

#[test]
fn a_tree_is_moved_copied_and_erased() {
    let folder = TempFolder::new("tree");
    folder.folder("from");
    folder.folder(r"from\inner");
    folder.file(r"from\inner\a", "content of a");
    folder.file(r"from\b", "content of b");
    folder.folder("to");
    let items = vec![folder.join("from")];

    let copy = Request::Copy {
        items: items.clone(),
        to: folder.join("to"),
    };
    let summary = go(&copy, Reply::Merge);
    assert_eq!((summary.done, summary.failed), (2, vec![]));

    // Once more beside what is there, and then the two folders become one.
    let summary = go(&copy, Reply::KeepBoth);
    assert_eq!(summary.added, [folder.join(r"to\from (2)")]);
    let summary = go(
        &Request::Move {
            items: items.clone(),
            to: folder.join("to"),
        },
        Reply::KeepBoth,
    );
    assert_eq!(summary.failed, []);
    assert_eq!(summary.added, [folder.join(r"to\from (3)")]);
    assert_eq!(folder.names(), ["to"]);
    let content = fs::read_to_string(folder.join(r"to\from (3)\inner\a"));
    assert_eq!(content.unwrap(), "content of a");

    let erase = Request::Erase {
        items: vec![folder.join("to")],
    };
    let summary = go(&erase, Reply::Erase);
    assert_eq!((summary.done, summary.failed), (6, vec![]));
    assert_eq!(folder.names(), [""; 0]);
}

/// Listings can lag behind for files that have two names.
#[test]
fn a_file_with_two_names_is_erased() {
    let folder = TempFolder::new("two-names");
    folder.folder("inner");
    folder.file(r"inner\one", "content");
    fs::hard_link(folder.join(r"inner\one"), folder.join("two")).unwrap();
    fs::write(folder.join("two"), "more content than before").unwrap();
    let erase = Request::Erase {
        items: vec![folder.join("inner")],
    };
    assert_eq!(go(&erase, Reply::Erase).failed, []);
    assert_eq!(folder.names(), ["two"]);
}

#[test]
fn folders_with_case_sensitivity() {
    let folder = TempFolder::new("sensitive");
    let from = folder.folder("from");
    let switched = Command::new("fsutil")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(&from)
        .arg("enable")
        .output();
    if !switched.is_ok_and(|output| output.status.success()) {
        println!("skipped: this Windows has no case-sensitive folders");
        return;
    }
    folder.file(r"from\A", "large");
    folder.file(r"from\a", "small");
    assert_eq!(children(&from).len(), 2);
    let to = folder.folder("to");
    drop(
        DISK.copy(&from.join("A"), &to.join("A"), &mut go_on)
            .unwrap(),
    );
    let clash = DISK.copy(&from.join("a"), &to.join("a"), &mut go_on);
    assert_eq!(clash.err(), Some(OpError::Exists));
    assert_eq!(fs::read_to_string(to.join("a")).unwrap(), "large");
}

/// Runs on a small FAT32 drive that the build machine makes for it.
#[test]
fn another_kind_of_drive() {
    let Some(drive) = std::env::var_os("FM_TEST_VOLUME") else {
        println!("skipped: FM_TEST_VOLUME names no drive to test on");
        return;
    };
    let here = TempFolder::new("here");
    let there = TempFolder::on(Path::new(&drive), "there");
    let volume = DISK.volume(&there.0).unwrap();
    assert!(!volume.keeps_streams);
    assert_eq!(volume.largest_file, u64::from(u32::MAX));
    assert!(volume.free < 100 * 1024 * 1024, "{volume:?}");
    assert_ne!(volume.id, DISK.volume(&here.0).unwrap().id);

    // The question is asked, and skipping keeps the file.
    let from = here.file("file", "content");
    fs::write(here.join("file:other"), "x").unwrap();
    let request = |from: &Path| Request::Move {
        items: vec![from.to_owned()],
        to: there.0.clone(),
    };
    assert_eq!(go(&request(&from), Reply::Skip).skipped, 1);
    assert_eq!(here.names(), ["file"]);
    assert_eq!(there.names(), [""; 0]);
    let summary = go(&request(&from), Reply::GoOn);
    assert_eq!((summary.done, summary.lost_streams), (1, 1));
    assert_eq!(here.names(), [""; 0]);

    // Replacing and removing work without the newer ways.
    let from = here.file("file", "newer content");
    let mut permissions = fs::metadata(&from).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&from, permissions).unwrap();
    let summary = go(&request(&from), Reply::Replace);
    assert_eq!((summary.done, &*summary.failed), (1, &[][..]));
    assert_eq!(
        fs::read_to_string(there.join("file")).unwrap(),
        "newer content"
    );
    let erase = Request::Erase {
        items: vec![there.join("file")],
    };
    assert_eq!(go(&erase, Reply::Erase).failed, []);
    assert_eq!(there.names(), [""; 0]);

    // Everything stays here when the drive gets full.
    let large = here.join("large");
    fs::write(&large, vec![1; volume.free as usize + 1024 * 1024]).unwrap();
    let copied = DISK.copy(&large, &there.join("large"), &mut go_on);
    assert_eq!(copied.err(), Some(OpError::DiskFull));
    let summary = go(&request(&large), Reply::GoOn);
    assert!(summary.is_cancelled, "{summary:?}");
    assert_eq!(here.names(), ["large"]);
    assert!(there.names().iter().all(|name| name == "large"));
}

/// Takes the drive away at the first question, and gives up on it at the second.
struct Unplug {
    image: OsString,
    asked: Mutex<Vec<Question>>,
}

impl Ask for Unplug {
    fn ask(&self, question: Question) -> Answer {
        let mut asked = self.asked.lock().unwrap();
        let reply = if asked.is_empty() {
            let detached = Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command"])
                .arg("Dismount-DiskImage -ImagePath $env:FM_TEST_PULLED_IMAGE")
                .env("FM_TEST_PULLED_IMAGE", &self.image)
                .output()
                .unwrap();
            assert!(detached.status.success(), "{detached:?}");
            Reply::KeepBoth
        } else {
            Reply::Cancel
        };
        asked.push(question);
        Answer {
            reply,
            // Other threads may have the same question by now.
            for_all: true,
        }
    }
}

/// Runs on a small drive that the build machine makes to be taken away.
#[test]
fn a_drive_that_is_pulled_out_asks_once() {
    let Some(image) = std::env::var_os("FM_TEST_PULLED_IMAGE") else {
        println!("skipped: FM_TEST_PULLED_IMAGE names no drive to take away");
        return;
    };
    let drive = PathBuf::from(std::env::var_os("FM_TEST_PULLED_VOLUME").unwrap());
    let here = TempFolder::new("pulled");
    let items: Vec<_> = (0..200)
        .map(|n| here.file(&format!("{n}"), "content"))
        .collect();
    for n in 0..200 {
        fs::write(drive.join(n.to_string()), "old").unwrap();
    }
    let person = Unplug {
        image,
        asked: Mutex::default(),
    };
    let request = Request::Move { items, to: drive };
    let bin = Always(Reply::Cancel);
    let summary = run(&request, &DISK, &bin, &person, &Control::default());
    let asked = person.asked.lock().unwrap();
    assert_eq!(asked.len(), 2, "{asked:?}");
    let error = OpError::Disconnected;
    assert!(matches!(&asked[1], Question::Stuck { error: now, .. } if *now == error));
    assert!(summary.is_cancelled);
    assert_eq!(summary.failed, []);
    assert_eq!(here.names().len(), 200);
}
