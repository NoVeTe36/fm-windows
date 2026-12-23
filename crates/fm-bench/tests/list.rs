#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct TempFolder(PathBuf);

impl TempFolder {
    /// Only reserves the name; the folder does not exist yet.
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("fm-bench-{name}-{}", std::process::id())))
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tree(folder: &TempFolder, count: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fm-bench"))
        .arg("tree")
        .arg(&folder.0)
        .args(["--count", count, "--seed", "1"])
        .output()
        .unwrap()
}

#[test]
fn a_tree_goes_into_a_new_folder_and_can_be_measured() {
    let folder = TempFolder::new("tree");
    let made = tree(&folder, "1000");
    assert!(made.status.success(), "{made:?}");
    assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1000);

    let out = TempFolder::new("result");
    fs::create_dir(&out.0).unwrap();
    let json = out.0.join("list.json");
    // From within, by a path as people type it: relative and with a slash.
    let measured = Command::new(env!("CARGO_BIN_EXE_fm-bench"))
        .current_dir(folder.0.parent().unwrap())
        .arg("list")
        .arg(PathBuf::from("./").join(folder.0.file_name().unwrap()))
        .args(["--runs", "2", "--out"])
        .arg(&json)
        .output()
        .unwrap();

    assert!(measured.status.success(), "{measured:?}");
    let json = fs::read_to_string(json).unwrap();
    assert!(json.contains("\"entries\": 1000"), "{json}");
    for measure in ["first_batch", "complete", "sort_by_name", "filter_per_key"] {
        assert!(
            json.contains(&format!("\"{measure}_median_ms\": ")),
            "{json}"
        );
        assert!(json.contains(&format!("\"{measure}_p95_ms\": ")), "{json}");
    }
}

#[test]
fn a_folder_with_anything_in_it_is_left_alone() {
    let folder = TempFolder::new("mine");
    fs::create_dir(&folder.0).unwrap();
    fs::write(folder.0.join("mine.txt"), "keep").unwrap();

    let refused = tree(&folder, "10");

    assert_eq!(refused.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("is not empty"));
    assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1);
}
