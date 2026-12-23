use std::path::Path;
use std::thread;

use fm_engine::{OpenError, Opener, ui_thread};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_NO_ASSOCIATION,
    ERROR_PATH_NOT_FOUND, WIN32_ERROR,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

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
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Err(OpenError::NotFound),
        ERROR_ACCESS_DENIED => Err(OpenError::AccessDenied),
        ERROR_NO_ASSOCIATION => Err(OpenError::NoApplication),
        WIN32_ERROR(code) => Err(OpenError::Other { code }),
    })
}

fn execute(path: &Path, verb: PCWSTR) -> Result<(), WIN32_ERROR> {
    // Many applications cannot read the verbatim form. But without it Windows would open
    // `a.txt` when asked for `a.txt.`.
    let file = if survives_clean_up(path) {
        HSTRING::from(path.as_os_str())
    } else {
        HSTRING::from(verbatim(path))
    };
    let folder = HSTRING::from(path.parent().unwrap_or(path).as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // The window reports errors itself. The call must finish before the thread ends.
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: verb,
        lpFile: PCWSTR(file.as_ptr()),
        lpDirectory: PCWSTR(folder.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `info` has its size set, and the strings it points to outlive the call.
    unsafe { ShellExecuteExW(&mut info) }.map_err(|error| {
        WIN32_ERROR::from_error(&error).unwrap_or(WIN32_ERROR(error.code().0 as u32))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_is_reported() {
        let path = std::env::temp_dir().join("fm-win-there-is-no-such-file.txt");
        // Windows shows its own message for some failures, which nobody could close here.
        assert_eq!(ShellOpener.open(&path), Err(OpenError::NotFound));
    }
}
