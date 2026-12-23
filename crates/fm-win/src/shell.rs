use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::thread;

use fm_engine::{OpenError, Opener, ui_thread};
use windows::Win32::Foundation::MAX_PATH;
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_FILENAME_EXCED_RANGE,
    ERROR_NO_ASSOCIATION, ERROR_PATH_NOT_FOUND, WIN32_ERROR,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_IDLIST, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHParseDisplayName,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Error, HSTRING, PCWSTR, w};

use crate::path::{survives_clean_up, verbatim};

/// Opens files as a double click in Explorer does, with the same safety prompts.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShellOpener;

impl Opener for ShellOpener {
    fn open(&self, path: &Path) -> Result<(), OpenError> {
        ui_thread::assert_not_here();
        // Shell extensions expect a thread with a single-threaded apartment. One of our own
        // also keeps whatever they leave behind away from the threads that read folders.
        thread::scope(|scope| {
            thread::Builder::new()
                .name("open file".to_owned())
                .spawn_scoped(scope, || open_in_apartment(path))
                .map_err(|error| OpenError::Other {
                    code: error.raw_os_error().unwrap_or_default() as u32,
                })?
                .join()
                .unwrap_or(Err(OpenError::Other { code: 0 }))
        })
    }
}

/// COM for the current thread, until dropped.
struct Apartment;

impl Apartment {
    fn enter() -> Result<Self, OpenError> {
        // SAFETY: The thread is new, so no other apartment is in the way, and `drop`
        // balances this call on the same thread.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .ok()
            .map_err(|error| OpenError::Other {
                code: error.code().0 as u32,
            })?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: `enter` succeeded on this thread; the type is only used as a local.
        unsafe { CoUninitialize() };
    }
}

fn open_in_apartment(path: &Path) -> Result<(), OpenError> {
    let _apartment = Apartment::enter()?;
    match execute(path, PCWSTR::null()) {
        // Lets the person pick an application, as Explorer does.
        Err(ERROR_NO_ASSOCIATION) => execute(path, w!("openas")),
        result => result,
    }
    .or_else(|error| match error {
        ERROR_CANCELLED => Ok(()),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_FILENAME_EXCED_RANGE => {
            Err(why_not_found(path))
        }
        ERROR_ACCESS_DENIED => Err(OpenError::AccessDenied),
        ERROR_NO_ASSOCIATION => Err(OpenError::NoApplication),
        WIN32_ERROR(code) => Err(OpenError::Other { code }),
    })
}

/// Tells a file that is gone from one that Windows cannot reach by its ordinary path.
fn why_not_found(path: &Path) -> OpenError {
    let is_long = path.as_os_str().encode_wide().count() >= MAX_PATH as usize;
    if is_long && std::fs::symlink_metadata(verbatim(path)).is_ok() {
        OpenError::PathTooLong
    } else {
        OpenError::NotFound
    }
}

/// A file as the shell knows it. Freed when dropped.
struct ShellItem(*mut ITEMIDLIST);

impl ShellItem {
    fn new(path: &Path) -> Result<Self, WIN32_ERROR> {
        let path = HSTRING::from(path.as_os_str());
        let mut item = ptr::null_mut();
        // SAFETY: `path` ends in a null and outlives the call; `item` receives the result.
        unsafe { SHParseDisplayName(&path, None, &mut item, 0, None) }.map_err(win32)?;
        Ok(Self(item))
    }
}

impl Drop for ShellItem {
    fn drop(&mut self) {
        // SAFETY: `SHParseDisplayName` allocated it for this, and nothing else frees it.
        unsafe { CoTaskMemFree(Some(self.0.cast())) };
    }
}

fn win32(error: Error) -> WIN32_ERROR {
    WIN32_ERROR::from_error(&error).unwrap_or(WIN32_ERROR(error.code().0 as u32))
}

fn execute(path: &Path, verb: PCWSTR) -> Result<(), WIN32_ERROR> {
    // Given a path, Windows would run `setup.exe` when asked for a file `setup` next to it.
    // An item is that very file. The shell has none for names like `a.txt.`: there, only
    // the verbatim form keeps Windows from opening `a.txt`.
    let (item, file) = if survives_clean_up(path) {
        (Some(ShellItem::new(path)?), None)
    } else {
        (None, Some(HSTRING::from(verbatim(path))))
    };
    let folder = HSTRING::from(path.parent().unwrap_or(path).as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // The window reports errors itself. The call must finish before the thread ends.
        fMask: SEE_MASK_FLAG_NO_UI
            | SEE_MASK_NOASYNC
            | if item.is_some() { SEE_MASK_IDLIST } else { 0 },
        lpVerb: verb,
        lpFile: file
            .as_ref()
            .map_or(PCWSTR::null(), |file| PCWSTR(file.as_ptr())),
        lpIDList: item.as_ref().map_or(ptr::null_mut(), |item| item.0.cast()),
        lpDirectory: PCWSTR(folder.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `info` has its size set, and what it points to outlives the call.
    unsafe { ShellExecuteExW(&mut info) }.map_err(win32)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn a_missing_file_is_reported() {
        let path = std::env::temp_dir().join("fm-win-there-is-no-such-file.txt");
        // Windows shows its own message for some failures, which nobody could close here.
        assert_eq!(ShellOpener.open(&path), Err(OpenError::NotFound));
    }

    /// `setup` must never start the `setup.cmd` next to it.
    #[test]
    fn a_file_without_extension_does_not_run_the_program_beside_it() {
        let folder = std::env::temp_dir().join(format!("fm-win-beside-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let file = folder.join("setup");
        let program = folder.join("setup.cmd");
        let trace = folder.join("ran.txt");
        std::fs::write(&file, "text").unwrap();
        std::fs::write(&program, "@echo ran>>\"%~dp0ran.txt\"\r\n").unwrap();
        let runs = || std::fs::read_to_string(&trace).map_or(0, |trace| trace.lines().count());

        let _apartment = Apartment::enter().unwrap();
        // Whether Windows then asks for an application or reports that there is none
        // depends on the computer.
        let _ = execute(&file, PCWSTR::null());
        // Started second, so once it has run, the first would have run as well.
        execute(&program, PCWSTR::null()).unwrap();
        let start = Instant::now();
        while runs() == 0 && start.elapsed() < Duration::from_secs(20) {
            thread::sleep(Duration::from_millis(50));
        }
        thread::sleep(Duration::from_secs(1));
        let runs = runs();

        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(runs, 1);
    }

    #[test]
    fn a_file_too_deep_for_the_shell_is_not_called_missing() {
        let top = std::env::temp_dir().join(format!("fm-win-deep-{}", std::process::id()));
        let folder = top.join("a".repeat(150)).join("b".repeat(150));
        std::fs::create_dir_all(verbatim(&folder)).unwrap();
        let path = folder.join("x.fm-unknown");
        std::fs::write(verbatim(&path), "text").unwrap();

        let reason = why_not_found(&path);

        std::fs::remove_dir_all(verbatim(&top)).unwrap();
        assert_eq!(reason, OpenError::PathTooLong);
        assert_eq!(why_not_found(&path), OpenError::NotFound);
    }
}
