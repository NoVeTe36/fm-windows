//! The real clipboard. These replace what is on it, so they run only where that was
//! allowed.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};

use fm_engine::{FileClipboard, Intent};
use fm_win::WindowsClipboard;

/// There is only one clipboard.
static TURN: Mutex<()> = Mutex::new(());

fn may_run() -> Option<MutexGuard<'static, ()>> {
    if std::env::var_os("FM_TEST_CLIPBOARD").is_none() {
        println!("skipped: FM_TEST_CLIPBOARD does not allow to replace what is on the clipboard");
        return None;
    }
    Some(TURN.lock().unwrap_or_else(PoisonError::into_inner))
}

#[test]
fn what_was_put_comes_back() {
    let Some(_turn) = may_run() else { return };
    let lone: PathBuf = OsString::from_wide(&[67, 58, 92, 0xD800]).into();
    let long = PathBuf::from(format!(
        r"C:\{}\x",
        "n".repeat(200) + r"\" + &"m".repeat(200)
    ));
    for intent in [Intent::Copy, Intent::Move] {
        let items = vec![r"C:\tệp tiếng Việt.txt".into(), long.clone(), lone.clone()];
        WindowsClipboard.put(&items, intent).unwrap();
        let clip = WindowsClipboard.get().unwrap().unwrap();
        assert_eq!((clip.items, clip.intent), (items, intent));
    }
}

#[test]
fn a_cut_is_pasted_once() {
    let Some(_turn) = may_run() else { return };
    let put = |path: &str| {
        let items = [PathBuf::from(path)];
        WindowsClipboard.put(&items, Intent::Move).unwrap();
        WindowsClipboard.get().unwrap().unwrap()
    };
    let first = put(r"C:\a");
    let second = put(r"C:\b");
    // The person has chosen something else meanwhile.
    WindowsClipboard.clear_if(first.ticket).unwrap();
    assert_eq!(WindowsClipboard.get().unwrap(), Some(second.clone()));
    WindowsClipboard.clear_if(second.ticket).unwrap();
    assert_eq!(WindowsClipboard.get().unwrap(), None);
}

#[test]
fn explorer_understands_the_clipboard() {
    let Some(_turn) = may_run() else { return };
    let items = [r"C:\Windows\win.ini", r"C:\Windows\System32"].map(PathBuf::from);
    WindowsClipboard.put(&items, Intent::Copy).unwrap();
    let powershell = |script: &str| {
        let output = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Sta", "-Command", script])
            .output();
        let output = match output {
            Ok(output) => output,
            Err(error) => panic!("no PowerShell: {error}"),
        };
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let read = powershell("(Get-Clipboard -Format FileDropList).FullName");
    let read: Vec<_> = read.lines().map(PathBuf::from).collect();
    assert_eq!(read, items);

    WindowsClipboard.put_text("\"C:\\a b\"".as_ref()).unwrap();
    assert_eq!(powershell("Get-Clipboard").trim(), "\"C:\\a b\"");

    // And the other way round.
    powershell(r"Set-Clipboard -LiteralPath C:\Windows\win.ini");
    let clip = WindowsClipboard.get().unwrap().unwrap();
    assert_eq!(clip.items, [PathBuf::from(r"C:\Windows\win.ini")]);
    assert_eq!(clip.intent, Intent::Copy);

    powershell("Set-Clipboard -Value text");
    assert_eq!(WindowsClipboard.get().unwrap(), None);
}
