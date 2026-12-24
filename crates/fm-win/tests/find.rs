//! Searching real folders on the machine that runs the tests.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use fm_core::Filter;
use fm_engine::{DirSource, FindEvent, FindSummary, Finder, Search};
use fm_win::WindowsSource;

/// A folder that disappears with the test, also when the test fails.
struct TempFolder(PathBuf);

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(format!(r"\\?\{}", self.0.display()));
    }
}

#[test]
fn finds_what_powershell_finds() {
    let folder =
        TempFolder(std::env::temp_dir().join(format!("fm-win-find-{}", std::process::id())));
    let root = PathBuf::from(format!(r"\\?\{}", folder.0.display()));
    let long = (0..6).fold(root.clone(), |path, ix| {
        path.join(format!("{ix} {}", "dài".repeat(16)))
    });
    fs::create_dir_all(&long).unwrap();
    assert!(long.as_os_str().len() > 260);
    fs::create_dir_all(root.join(r"Hồ sơ\Đề xuất")).unwrap();
    for file in [
        root.join("báo cáo.docx"),
        root.join(r"Hồ sơ\Báo cáo 2.docx"),
        root.join(r"Hồ sơ\Đề xuất\BAO CAO.txt"),
        root.join(r"Hồ sơ\Đề xuất\khác.txt"),
        long.join("bao cao cuoi.txt"),
        root.join("bao cao an.txt"),
    ] {
        fs::write(file, b"x").unwrap();
    }
    let run = |program: &str, arguments: &[&str]| {
        let output = Command::new(program).args(arguments).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let hidden = folder.0.join("bao cao an.txt");
    run("attrib", &["+h", hidden.to_str().unwrap()]);
    let link = folder.0.join("bao cao link");
    let target = folder.0.join("Hồ sơ");
    let (link, target) = (link.to_str().unwrap(), target.to_str().unwrap());
    run("cmd", &["/c", "mklink", "/J", link, target]);

    // Windows PowerShell stops at 260 characters unless told otherwise.
    let script = format!(
        "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \
         Get-ChildItem -LiteralPath '{}' -Recurse -Force | \
         Where-Object {{ $_.Name -match 'b[aá]o c[aá]o' }} | ForEach-Object {{ $_.FullName }}",
        root.display()
    );
    let expected: BTreeSet<String> = run("pwsh", &["-NoProfile", "-Command", &script])
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(expected.len(), 6, "{expected:?}");

    let finding = Finder::new(Arc::new(WindowsSource)).start(Search {
        root,
        filter: Filter::new("bao cao"),
        shows_hidden: true,
    });
    let mut paths = BTreeSet::new();
    let summary = loop {
        match finding.events.recv_blocking().unwrap() {
            FindEvent::Found(found) => {
                for ix in 0..found.table().len() as u32 {
                    let path = found.path(ix).unwrap();
                    assert!(paths.insert(path.to_str().unwrap().to_owned()), "{path:?}");
                }
            }
            FindEvent::Done(summary) => break summary,
            FindEvent::Failed(error) => panic!("{error}"),
            FindEvent::Progress { .. } | FindEvent::Slow => {}
        }
    };
    assert_eq!(paths, expected);
    assert_eq!(summary, FindSummary::default());
}

#[test]
fn a_share_is_not_near() {
    assert!(!WindowsSource.is_near(r"\\localhost\C$\".as_ref()));
    assert!(!WindowsSource.is_near(r"\\wsl.localhost\Ubuntu\".as_ref()));
}
