use std::path::{Component, Path, Prefix};
use std::sync::Arc;

use fm_engine::{Change, FolderWatch, ListError, Stop, WatchError, ui_thread};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_FUNCTION, ERROR_NOTIFY_ENUM_DIR, HANDLE,
    WAIT_FAILED, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_NOTIFY_CHANGE_ATTRIBUTES,
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_CHANGE_SIZE, ReadDirectoryChangesW,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};

use crate::drives::{can_stay_open, mask};
use crate::list::{Folder, list_error, no_dialogs};

/// Room for the names of changes, which nobody reads: when it overflows, Windows says so,
/// and that is a change like any other. Aligned to 4 bytes as Windows asks.
const BUFFER_LEN: usize = 4 * 1024 / size_of::<u32>();

/// Watches folders with one open handle each.
///
/// Folders on drives that can be unplugged are not watched, since an open handle keeps
/// Windows from letting go of the drive.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsWatch;

impl FolderWatch for WindowsWatch {
    fn watch(&self, at: &Path, stop: &Stop, on: &mut dyn FnMut(Change)) -> Result<(), WatchError> {
        ui_thread::assert_not_here();
        no_dialogs();
        if let Some(Component::Prefix(prefix)) = at.components().next()
            && let Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) = prefix.kind()
            && !can_stay_open(char::from(letter))
        {
            return Err(WatchError::NotSupported);
        }
        let stopped = Arc::new(Event::new().map_err(list_error)?);
        stop.on_stop(Box::new({
            let stopped = Arc::clone(&stopped);
            move || stopped.set()
        }));
        let mut reading = Reading::new(Folder::open(at, FILE_FLAG_OVERLAPPED)?)?;
        let mut is_first = true;
        loop {
            // The first read tells Windows to collect changes, also between later reads.
            if let Err(error) = reading.start() {
                if error == ERROR_INVALID_FUNCTION.into() {
                    return Err(WatchError::NotSupported);
                }
                return lost(at, reading, &error, on);
            }
            if std::mem::take(&mut is_first) {
                on(Change::Ready);
            }
            if !reading.wait(&stopped)? {
                return Ok(());
            }
            match reading.finish() {
                Ok(()) => on(Change::Changed),
                Err(error) if error == ERROR_NOTIFY_ENUM_DIR.into() => on(Change::Changed),
                Err(error) => return lost(at, reading, &error, on),
            }
        }
    }

    fn drives(&self) -> u32 {
        ui_thread::assert_not_here();
        mask()
    }
}

/// Finds out whether the folder is gone or only watching it ended.
fn lost(
    at: &Path,
    reading: Reading,
    error: &windows::core::Error,
    on: &mut dyn FnMut(Change),
) -> Result<(), WatchError> {
    // Until this handle is closed, a deleted folder only refuses access.
    drop(reading);
    let was_denied = *error == ERROR_ACCESS_DENIED.into();
    on(Change::Lost(
        match Folder::open(at, FILE_FLAGS_AND_ATTRIBUTES(0)) {
            Ok(_) => return Err(list_error(error.clone()).into()),
            // Someone else still holds the deleted folder.
            Err(ListError::AccessDenied) if was_denied => ListError::NotFound,
            Err(error) => error,
        },
    ));
    Ok(())
}

/// Something one thread sets and another waits for.
struct Event(HANDLE);

// SAFETY: Windows lets any thread use an event at any time while it is open, and it is open
// until it is dropped.
unsafe impl Send for Event {}
// SAFETY: As above.
unsafe impl Sync for Event {}

impl Event {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: Takes no pointers. The event stays set until a read resets it.
        unsafe { CreateEventW(None, true, false, None) }.map(Self)
    }

    fn set(&self) {
        // SAFETY: The handle is open. Setting an open event does not fail.
        let _ = unsafe { SetEvent(self.0) };
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: The handle came from `CreateEventW` and nothing else closes it.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A read of changes that Windows finishes on its own time.
///
/// While `is_pending`, Windows writes into `buffer` and `state`: both have a place of their
/// own on the heap, are not touched, and are not freed before the read has ended.
struct Reading {
    folder: Folder,
    done: Event,
    buffer: Box<[u32; BUFFER_LEN]>,
    state: Box<OVERLAPPED>,
    is_pending: bool,
}

impl Reading {
    fn new(folder: Folder) -> Result<Self, ListError> {
        Ok(Self {
            folder,
            done: Event::new().map_err(list_error)?,
            buffer: Box::new([0; BUFFER_LEN]),
            state: Box::default(),
            is_pending: false,
        })
    }

    fn start(&mut self) -> windows::core::Result<()> {
        debug_assert!(!self.is_pending, "the last read has not ended");
        *self.state = OVERLAPPED {
            hEvent: self.done.0,
            ..OVERLAPPED::default()
        };
        // SAFETY: The handle is open for overlapped reads. The buffer, its size and the state
        // match, and stay in place until the read has ended; see `Reading`.
        unsafe {
            ReadDirectoryChangesW(
                self.folder.handle(),
                self.buffer.as_mut_ptr().cast(),
                size_of_val(&*self.buffer) as u32,
                false,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_ATTRIBUTES
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_LAST_WRITE,
                None,
                Some(&raw mut *self.state),
                None,
            )
        }?;
        self.is_pending = true;
        Ok(())
    }

    /// Waits for the read. Returns `false` when `stopped` comes first.
    fn wait(&self, stopped: &Event) -> Result<bool, ListError> {
        // SAFETY: Both handles are open during the call.
        let event = unsafe { WaitForMultipleObjects(&[stopped.0, self.done.0], false, INFINITE) };
        match event {
            WAIT_FAILED => Err(list_error(windows::core::Error::from_thread())),
            event => Ok(event != WAIT_OBJECT_0),
        }
    }

    /// Takes the result, waiting for it if necessary.
    fn finish(&mut self) -> windows::core::Result<()> {
        let mut len = 0;
        // SAFETY: The handle is open, and `state` belongs to the read started last.
        let result =
            unsafe { GetOverlappedResult(self.folder.handle(), &*self.state, &mut len, true) };
        self.is_pending = false;
        result
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        if self.is_pending {
            // SAFETY: The handle is open, and `state` belongs to the pending read. If the read
            // has just ended by itself, there is nothing to cancel.
            let _ = unsafe { CancelIoEx(self.folder.handle(), Some(&*self.state)) };
            // Windows may write until this returns.
            let _ = self.finish();
        }
    }
}
