//! The real Recycle Bin. Each test takes back exactly what it put there, and nothing ever
//! empties the bin.

#![expect(clippy::unwrap_used, reason = "a test may stop at the first surprise")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use fm_engine::Stop;
use fm_engine::ops::{OpError, RecycleBin, Recycled};
use fm_win::ShellRecycleBin;

/// A folder that disappears with the test, also when the test fails.
struct TempFolder(PathBuf);

impl TempFolder {
    fn new(name: &str) -> Self {
        Self::on(&std::env::temp_dir(), name)
    }

    fn on(parent: &Path, name: &str) -> Self {
        let path = parent.join(format!("fm-win-bin-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        // As a listing would name it, without short forms like `RUNNER~1`.
        let long = fs::canonicalize(&path).unwrap();
        Self(PathBuf::from(
            long.to_str().unwrap().trim_start_matches(r"\\?\"),
        ))
    }

    fn verbatim(&self) -> PathBuf {
        PathBuf::from(format!(r"\\?\{}", self.0.display()))
    }

    fn file(&self, name: &str, content: &str) -> PathBuf {
        fs::write(self.verbatim().join(name), content).unwrap();
        self.0.join(name)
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

fn recycle(items: &[PathBuf]) -> Vec<Recycled> {
    let mut became = vec![None; items.len()];
    ShellRecycleBin
        .recycle(items, &Stop::default(), &mut |ix, result| {
            assert_eq!(became[ix].replace(result), None, "told twice");
        })
        .unwrap();
    became.into_iter().map(Option::unwrap).collect()
}

fn powershell(script: &str, argument: &Path) -> String {
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(script)
        .env("FM_TEST_PATH", argument)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{error}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Brings back what was deleted from `path`, and says how many such things there were.
///
/// The bin keeps a file `$I…` with the old path beside each thing `$R…`.
fn restore(path: &Path) -> usize {
    let script = r#"
        $wanted = $env:FM_TEST_PATH
        $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        $bin = Join-Path ([IO.Path]::GetPathRoot($wanted)) "`$Recycle.Bin\$sid"
        $found = 0
        foreach ($note in Get-ChildItem -LiteralPath $bin -Force -Filter '$I*') {
            $bytes = [IO.File]::ReadAllBytes($note.FullName)
            if ($bytes.Length -lt 28) { continue }
            $old = [Text.Encoding]::Unicode.GetString($bytes, 28, $bytes.Length - 28).TrimEnd([char]0)
            if ($old -ne $wanted) { continue }
            $kept = Join-Path $bin ('$R' + $note.Name.Substring(2))
            # Beside other work on the bin, Windows now and then leaves a note without a file.
            if (-not (Test-Path -LiteralPath $kept)) { continue }
            Move-Item -LiteralPath $kept -Destination $wanted
            Remove-Item -LiteralPath $note.FullName -Force
            $found++
        }
        $found
    "#;
    powershell(script, path).parse().unwrap()
}

#[test]
fn a_recycled_file_can_be_restored() {
    let folder = TempFolder::new("restore");
    let path = folder.file("tệp cần giữ.txt", "content");
    assert_eq!(recycle(std::slice::from_ref(&path)), [Recycled::Done]);
    assert_eq!(folder.names(), [""; 0]);
    assert_eq!(restore(&path), 1);
    assert_eq!(fs::read_to_string(&path).unwrap(), "content");
}

#[test]
fn the_shell_gets_exactly_the_named_file() {
    let folder = TempFolder::new("exact");
    let plain = folder.file("a", "without");
    let dot = folder.file("a.", "with a dot");
    let verbatim = PathBuf::from(format!(r"\\?\{}", dot.display()));
    assert_eq!(
        recycle(&[dot, verbatim]),
        [Recycled::WouldErase, Recycled::WouldErase]
    );
    assert_eq!(folder.names(), ["a", "a."]);
    assert_eq!(recycle(std::slice::from_ref(&plain)), [Recycled::Done]);
    assert_eq!(folder.names(), ["a."]);
    assert_eq!(restore(&plain), 1);
}

#[test]
fn what_belongs_together_for_explorer_is_not_taken_along() {
    let folder = TempFolder::new("page");
    let page = folder.file("page.html", "a page");
    fs::create_dir(folder.0.join("page_files")).unwrap();
    assert_eq!(recycle(std::slice::from_ref(&page)), [Recycled::Done]);
    assert_eq!(folder.names(), ["page_files"]);
    assert_eq!(restore(&page), 1);
}

#[test]
fn one_refused_item_does_not_stop_the_others() {
    let folder = TempFolder::new("others");
    let items = [
        folder.file("one", "1"),
        folder.file("two.", "2"),
        folder.0.join("missing"),
        folder.file("three", "3"),
    ];
    assert_eq!(
        recycle(&items),
        [
            Recycled::Done,
            Recycled::WouldErase,
            Recycled::Failed(OpError::NotFound),
            Recycled::Done
        ]
    );
    assert_eq!(folder.names(), ["two."]);
    assert_eq!(restore(&items[0]), 1);
    assert_eq!(restore(&items[3]), 1);
}

#[test]
fn a_file_in_use_stays() {
    use std::os::windows::fs::OpenOptionsExt;
    let folder = TempFolder::new("use");
    let used = folder.file("used", "content");
    let free = folder.file("free", "content");
    let open = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&used)
        .unwrap();
    let became = recycle(&[used, free.clone()]);
    drop(open);
    assert_eq!(became, [Recycled::Failed(OpError::InUse), Recycled::Done]);
    assert_eq!(folder.names(), ["used"]);
    assert_eq!(restore(&free), 1);
}

#[test]
fn a_junction_goes_to_the_bin_alone() {
    let folder = TempFolder::new("junction");
    let target = folder.0.join("target");
    fs::create_dir(&target).unwrap();
    folder.file(r"target\kept", "content");
    let junction = folder.0.join("junction");
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/j"])
        .args([&junction, &target])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let became = recycle(std::slice::from_ref(&junction));
    assert_eq!(folder.names(), ["target"], "{became:?}");
    assert_eq!(fs::read_to_string(target.join("kept")).unwrap(), "content");
    assert_eq!(became, [Recycled::Done]);
    assert_eq!(restore(&junction), 1);
}

#[test]
fn places_without_a_bin_are_told_and_not_touched() {
    let folder = TempFolder::new("places");
    let file = folder.file("file", "content");
    let mut deep = folder.verbatim();
    while deep.as_os_str().len() < 400 {
        deep.push("n".repeat(60));
    }
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("file"), "content").unwrap();
    let deep = deep.join("file");
    let deep = PathBuf::from(deep.to_str().unwrap().trim_start_matches(r"\\?\"));
    assert_eq!(recycle(&[deep]), [Recycled::WouldErase]);

    // The same drive as other computers would see it.
    let path = file.to_str().unwrap();
    let share = format!(r"\\localhost\{}$\{}", &path[..1], &path[3..]);
    if fs::metadata(&share).is_ok() {
        assert_eq!(recycle(&[share.into()]), [Recycled::WouldErase]);
    } else {
        println!("skipped: this computer does not share its drives with itself");
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), "content");
}

#[test]
fn a_stopped_job_recycles_nothing() {
    let folder = TempFolder::new("stopped");
    let file = folder.file("file", "content");
    let stop = Stop::default();
    stop.stop();
    let ended = ShellRecycleBin.recycle(&[file], &stop, &mut |_, _| panic!("nothing to tell"));
    assert_eq!(ended, Err(OpError::Stopped));
    assert_eq!(folder.names(), ["file"]);
}

/// Says how many MB the Recycle Bin of the small test drive may hold. The build machine makes
/// that drive for the tests here; elsewhere there is none.
fn small_bin(megabytes: u32) -> Option<PathBuf> {
    let Some(drive) = std::env::var_os("FM_TEST_BIN_VOLUME") else {
        println!("skipped: FM_TEST_BIN_VOLUME names no drive to test on");
        return None;
    };
    let drive = PathBuf::from(drive);
    let script = r"
        $volume = (mountvol $env:FM_TEST_PATH /L).Trim()
        $guid = [regex]::Match($volume, '\{.*\}').Value
        $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\' + $guid
        New-Item -Path $key -Force | Out-Null
        Set-ItemProperty -Path $key -Name NukeOnDelete -Value 0 -Type DWord
        $guid
        Set-ItemProperty -Path $key -Type DWord -Name MaxCapacity -Value ";
    let guid = powershell(&format!("{script}{megabytes}"), &drive);
    assert!(guid.starts_with('{'), "{guid}");
    Some(drive)
}

/// One test, since both parts need the bin to themselves.
#[test]
fn what_does_not_fit_is_not_erased() {
    const MB: usize = 1 << 20;
    let Some(drive) = small_bin(1) else {
        return;
    };
    let folder = TempFolder::on(&drive, "quota");
    let large = folder.0.join("large");
    fs::write(&large, vec![7; 5 * MB]).unwrap();
    let inside = folder.0.join("folder");
    fs::create_dir(&inside).unwrap();
    // Each of them would fit alone.
    for name in ["a", "b", "c", "d"] {
        fs::write(inside.join(name), vec![7; MB / 2]).unwrap();
    }
    let small = folder.file("small", "content");

    let became = recycle(&[large.clone(), small.clone(), inside.clone()]);
    assert_eq!(folder.names(), ["folder", "large"], "{became:?}");
    assert_eq!(fs::metadata(&large).unwrap().len(), 5 * MB as u64);
    assert_eq!(fs::read_dir(&inside).unwrap().count(), 4);
    assert_eq!(
        became,
        [Recycled::WouldErase, Recycled::Done, Recycled::WouldErase]
    );
    assert_eq!(restore(&small), 1);

    // A full bin lets go of what is oldest there, not of what comes now.
    small_bin(10);
    let folder = TempFolder::on(&drive, "full");
    for round in 0..3 {
        let items = [0, 1, 2, 3].map(|ix| folder.0.join(format!("{round}-{ix}")));
        for item in &items {
            fs::write(item, vec![7; 4 * MB]).unwrap();
        }
        assert_eq!(recycle(&items), [Recycled::Done; 4], "round {round}");
        assert_eq!(folder.names(), [""; 0]);
        assert_eq!(restore(&items[3]), 1);
        fs::remove_file(&items[3]).unwrap();
    }
}
