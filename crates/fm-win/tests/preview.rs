//! Reading files for a preview, in a folder of the test's own.

#![expect(clippy::unwrap_used, reason = "a test may stop at the first surprise")]

use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::Command;

use fm_engine::{PreviewError, PreviewSource, Stop};
use fm_win::WindowsPreview;

struct TempFolder(PathBuf);

impl TempFolder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("fm-preview-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, content).unwrap();
        path
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Pictures are not decoded here, so there is no helper.
fn source() -> WindowsPreview {
    WindowsPreview::new(PathBuf::new())
}

fn read(path: &std::path::Path, limit: u64) -> Result<Vec<u8>, PreviewError> {
    source().read(path, limit, &Stop::default())
}

#[test]
fn only_the_start_is_read() {
    let folder = TempFolder::new("start");
    let content: Vec<u8> = (0..200_000_u32).map(|n| n as u8).collect();
    let file = folder.file("tệp", &content);
    assert_eq!(read(&file, 150_000).unwrap(), content[..150_000]);
    assert_eq!(read(&file, 1 << 20).unwrap(), content);
    assert_eq!(read(&folder.file("empty", b""), 10).unwrap(), b"");

    let stop = Stop::default();
    stop.stop();
    let stopped = source().read(&file, 10, &stop);
    assert_eq!(stopped, Err(PreviewError::Stopped));
    let missing = read(&folder.0.join("missing"), 10);
    assert_eq!(missing, Err(PreviewError::NotFound));
    assert_eq!(read(&folder.0, 10), Err(PreviewError::NotSupported));
}

#[test]
fn previewing_does_not_get_in_the_way() {
    let folder = TempFolder::new("way");
    // Somebody writes to it, and it can still be read.
    let file = folder.file("written", b"content");
    let writer = OpenOptions::new().append(true).open(&file).unwrap();
    assert_eq!(read(&file, 100).unwrap(), b"content");
    drop(writer);

    // Nobody can read what a program keeps to itself.
    let own = OpenOptions::new().read(true).share_mode(0).open(&file);
    assert_eq!(read(&file, 100), Err(PreviewError::InUse));
    drop(own);

    // While it is being read over and over, it can be written, renamed and erased.
    let stop = Stop::default();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.is_stopped() {
                let _ = read(&file, 1 << 20);
            }
        });
        for round in 0..200 {
            let work = || {
                fs::write(&file, vec![7; 100_000])?;
                let other = folder.0.join("other");
                fs::rename(&file, &other)?;
                fs::remove_file(&other)
            };
            let done: std::io::Result<()> = work();
            if done.is_err() {
                stop.stop();
            }
            assert!(done.is_ok(), "{round}: {done:?}");
        }
        stop.stop();
    });
}

#[test]
fn online_files_are_not_read() {
    let folder = TempFolder::new("online");
    let file = folder.file("offline", b"content");
    let done = Command::new("attrib").arg("+o").arg(&file).output();
    assert!(done.unwrap().status.success());
    assert_eq!(read(&file, 100), Err(PreviewError::OnlineOnly));
}

#[test]
fn files_that_windows_compressed_are_read() {
    let folder = TempFolder::new("compressed");
    let content = b"the same again and again\n".repeat(4000);
    let file = folder.file("compact", &content);
    let done = Command::new("compact")
        .args(["/c", "/exe:lzx"])
        .arg(&file)
        .output();
    println!("{done:?}");
    assert_eq!(read(&file, 1 << 20).unwrap(), content);
}

#[test]
fn text_in_the_code_page_of_the_system() {
    assert_eq!(source().system_text(b"abc").as_deref(), Some("abc"));
    assert_eq!(source().system_text(b"").as_deref(), Some(""));
    // All of the usual pages have something for these.
    let text = source().system_text(b"caf\xe9 x").unwrap();
    assert!(text.starts_with("caf"), "{text}");
}
