#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use std::fs;
use std::os::windows::fs::{FileTimesExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

struct TempFolder(PathBuf);

impl TempFolder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("fm-bench-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        // Read-only files would stay.
        let _ = Command::new("attrib")
            .args(["-r", "-h", "-s", "/s", "/d"])
            .arg(self.0.join("*"))
            .output();
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn copying_is_measured_beside_robocopy() {
    let folder = TempFolder::new("times");
    let out = folder.0.join("copy.json");
    let run = |out: &Path| {
        Command::new(env!("CARGO_BIN_EXE_fm-bench"))
            .args(["copy", "--files", "1500", "--size", "100", "--out"])
            .arg(out)
            .output()
            .unwrap()
    };
    let measured = run(&out);
    assert!(measured.status.success(), "{measured:?}");
    let json = fs::read_to_string(&out).unwrap();
    for name in ["files\": 1500", "fm_median_ms", "robocopy_p95_ms"] {
        assert!(json.contains(name), "{json}");
    }
    // Nothing is left of what was measured.
    assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1);

    let work = folder.0.join("copy.work");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("mine.txt"), "keep").unwrap();
    let refused = run(&out);
    assert_eq!(refused.status.code(), Some(2));
    assert_eq!(fs::read_to_string(work.join("mine.txt")).unwrap(), "keep");
}

/// Everything about a tree that a copy should keep, one line for each file and folder.
fn describe(folder: &Path, at: &str, lines: &mut Vec<String>) {
    /// Whether the archive bit is set is up to whoever makes backups.
    const ARCHIVE: u32 = 0x20;
    let mut entries: Vec<_> = fs::read_dir(folder).unwrap().map(Result::unwrap).collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let data = fs::symlink_metadata(&path).unwrap();
        let name = format!("{at}/{}", entry.file_name().display());
        let content = if data.is_dir() {
            String::new()
        } else {
            format!("{:?}", fs::read(&path).unwrap())
        };
        let mut beside = path.clone().into_os_string();
        beside.push(":note");
        let stream = fs::read_to_string(beside).ok();
        lines.push(format!(
            "{name} {:#x} {} {} {content} {stream:?}",
            data.file_attributes() & !ARCHIVE,
            data.creation_time(),
            data.last_write_time(),
        ));
        if data.is_dir() {
            describe(&path, &name, lines);
        }
    }
}

#[test]
fn a_copy_is_what_robocopy_makes() {
    let folder = TempFolder::new("same");
    // Verbatim, for the path that is too long.
    let base = fs::canonicalize(&folder.0).unwrap();
    let source = base.join("source");
    let deep = source.join("d".repeat(100)).join("e".repeat(100));
    fs::create_dir_all(deep.join("f".repeat(100))).unwrap();
    fs::create_dir_all(source.join("Thư mục trống")).unwrap();
    for (name, content) in [
        ("Báo cáo quý 3.docx", "content".repeat(1000)),
        ("empty", String::new()),
        ("read-only.txt", "r".to_owned()),
        ("hidden.txt", "h".to_owned()),
        ("noted.txt", "n".to_owned()),
        ("noted.txt:note", "beside the content".to_owned()),
        ("😀.png", "p".to_owned()),
    ] {
        fs::write(source.join(name), content).unwrap();
    }
    fs::write(deep.join("f".repeat(100)).join("deep.txt"), "deep").unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let times = fs::FileTimes::new()
        .set_modified(old)
        .set_accessed(old)
        .set_created(old);
    for name in ["empty", "Báo cáo quý 3.docx"] {
        let file = fs::File::options().write(true).open(source.join(name));
        file.unwrap().set_times(times).unwrap();
    }
    for (flag, name) in [("+r", "read-only.txt"), ("+h", "hidden.txt")] {
        let file = folder.0.join("source").join(name);
        let done = Command::new("attrib").arg(flag).arg(file).status();
        assert!(done.unwrap().success());
    }

    let ours = base.join("ours");
    fs::create_dir(&ours).unwrap();
    fm_bench::copy::copy(&source, &ours).unwrap();
    let theirs = base.join("theirs");
    // It takes no verbatim paths and handles long ones by itself.
    let done = Command::new("robocopy")
        .arg(folder.0.join("source"))
        .arg(folder.0.join("theirs"))
        .args(["/E", "/COPY:DAT", "/DCOPY:DAT", "/R:0"])
        .output()
        .unwrap();
    assert!(done.status.code().unwrap() < 8, "{done:?}");

    let lines = |folder: &Path| {
        let mut lines = Vec::new();
        describe(folder, "", &mut lines);
        lines
    };
    let expected = lines(&source);
    assert_eq!(expected.len(), 11);
    assert_eq!(lines(&ours.join("source")), expected);
    assert_eq!(lines(&theirs), expected);
}
