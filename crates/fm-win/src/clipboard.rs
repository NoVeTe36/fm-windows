use std::ffi::{OsStr, OsString};
use std::mem::offset_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::thread;
use std::time::Duration;

use fm_engine::{Clip, ClipError, FileClipboard, Intent, ui_thread};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, WIN32_ERROR};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
};
use windows::Win32::UI::Shell::{CFSTR_PREFERREDDROPEFFECT, DROPFILES};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::{Error, w};

use crate::list::read;

const TRIES: usize = 10;
const PAUSE: Duration = Duration::from_millis(20);

/// The clipboard of Windows, with files as Explorer puts and reads them.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsClipboard;

impl FileClipboard for WindowsClipboard {
    fn put(&self, items: &[PathBuf], intent: Intent) -> Result<(), ClipError> {
        ui_thread::assert_not_here();
        let effect = match intent {
            Intent::Copy => DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0,
            Intent::Move => DROPEFFECT_MOVE.0,
        };
        // Windows takes data only from the owner of a window.
        let owner = Window::new()?;
        let clipboard = Clipboard::open(Some(owner.0))?;
        clipboard.clear()?;
        clipboard.set(drop_effect(), &effect.to_ne_bytes())?;
        clipboard.set(u32::from(CF_HDROP.0), &drop_files(items)?)
    }

    fn put_text(&self, text: &OsStr) -> Result<(), ClipError> {
        ui_thread::assert_not_here();
        let owner = Window::new()?;
        let clipboard = Clipboard::open(Some(owner.0))?;
        clipboard.clear()?;
        let units = text.encode_wide().chain([0]);
        let data: Vec<u8> = units.flat_map(u16::to_ne_bytes).collect();
        clipboard.set(u32::from(CF_UNICODETEXT.0), &data)
    }

    fn get(&self) -> Result<Option<Clip>, ClipError> {
        ui_thread::assert_not_here();
        let clipboard = Clipboard::open(None)?;
        let Some(files) = clipboard.get(u32::from(CF_HDROP.0))? else {
            return Ok(None);
        };
        let effect = clipboard.get(drop_effect())?;
        let items = parse(&files).ok_or(ClipError::Broken)?;
        let clip = Clip {
            items,
            intent: effect.map_or(Intent::Copy, |effect| intent(&effect)),
            // Nobody can change it while it is open here.
            ticket: ticket(),
        };
        Ok(Some(clip).filter(|clip| !clip.items.is_empty()))
    }

    fn clear_if(&self, ticket_then: u32) -> Result<(), ClipError> {
        ui_thread::assert_not_here();
        let clipboard = Clipboard::open(None)?;
        if ticket() == ticket_then {
            clipboard.clear()?;
        }
        Ok(())
    }
}

fn ticket() -> u32 {
    // SAFETY: Only reads a number.
    unsafe { GetClipboardSequenceNumber() }
}

/// The format in which programs say whether to copy or to move.
fn drop_effect() -> u32 {
    // SAFETY: The name is null-terminated.
    unsafe { RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) }
}

fn intent(effect: &[u8]) -> Intent {
    let effect = read(effect, 0).map_or(0, u32::from_ne_bytes);
    if effect & DROPEFFECT_MOVE.0 != 0 && effect & DROPEFFECT_COPY.0 == 0 {
        Intent::Move
    } else {
        Intent::Copy
    }
}

/// A window that nobody sees, closed when dropped.
struct Window(HWND);

impl Window {
    fn new() -> Result<Self, ClipError> {
        // SAFETY: The class is part of Windows, and the names are null-terminated.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        };
        window.map(Self).map_err(clip_error)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: It was made on this thread, which the type does not leave, and nothing
        // else closes it.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

/// The clipboard, held until dropped.
struct Clipboard(());

impl Clipboard {
    fn open(owner: Option<HWND>) -> Result<Self, ClipError> {
        for _ in 0..TRIES {
            // SAFETY: The window, if any, exists. `drop` balances the call.
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Ok(Self(()));
            }
            thread::sleep(PAUSE);
        }
        Err(ClipError::Busy)
    }

    fn clear(&self) -> Result<(), ClipError> {
        // SAFETY: The clipboard is open on this thread.
        unsafe { EmptyClipboard() }.map_err(clip_error)
    }

    fn set(&self, format: u32, data: &[u8]) -> Result<(), ClipError> {
        // SAFETY: Asks for memory that is not used otherwise.
        let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, data.len()) }.map_err(clip_error)?;
        // SAFETY: The memory was just allocated with room for `data`. The clipboard is open
        // on this thread, and takes over the memory only if it accepts the data.
        unsafe {
            let target = GlobalLock(memory);
            if target.is_null() {
                let _ = GlobalFree(Some(memory));
                return Err(clip_error(Error::from_thread()));
            }
            target
                .cast::<u8>()
                .copy_from_nonoverlapping(data.as_ptr(), data.len());
            // Says that nobody holds the memory any more, in the form of an error.
            let _ = GlobalUnlock(memory);
            if let Err(error) = SetClipboardData(format, Some(HANDLE(memory.0))) {
                let _ = GlobalFree(Some(memory));
                return Err(clip_error(error));
            }
        }
        Ok(())
    }

    /// A copy of the data in this format, or nothing if there is none.
    fn get(&self, format: u32) -> Result<Option<Vec<u8>>, ClipError> {
        // SAFETY: Only asks. The clipboard is open on this thread.
        if unsafe { IsClipboardFormatAvailable(format) }.is_err() {
            return Ok(None);
        }
        // SAFETY: The clipboard is open on this thread, and the memory stays valid until it
        // is closed. The size comes from Windows and not from the other program.
        unsafe {
            let memory = HGLOBAL(GetClipboardData(format).map_err(clip_error)?.0);
            let data = GlobalLock(memory);
            if data.is_null() {
                return Err(ClipError::Broken);
            }
            let bytes = std::slice::from_raw_parts(data.cast::<u8>(), GlobalSize(memory));
            let bytes = bytes.to_vec();
            let _ = GlobalUnlock(memory);
            Ok(Some(bytes))
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: `open` succeeded on this thread, which the value does not leave.
        let _ = unsafe { CloseClipboard() };
    }
}

fn clip_error(error: Error) -> ClipError {
    let code = WIN32_ERROR::from_error(&error);
    ClipError::Other {
        code: code.map_or(error.code().0 as u32, |code| code.0),
    }
}

/// The list of files as `CF_HDROP`: a header, then each path with a null, then one more null.
fn drop_files(items: &[PathBuf]) -> Result<Vec<u8>, ClipError> {
    let mut data = vec![0; size_of::<DROPFILES>()];
    let start = size_of::<DROPFILES>() as u32;
    let mut set = |offset: usize, value: u32| {
        data[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
    };
    set(offset_of!(DROPFILES, pFiles), start);
    set(offset_of!(DROPFILES, fWide), 1);
    for item in items {
        for unit in item.as_os_str().encode_wide() {
            if unit == 0 {
                // It would end the path early and name another file.
                return Err(ClipError::Broken);
            }
            data.extend(unit.to_ne_bytes());
        }
        data.extend([0, 0]);
    }
    data.extend([0, 0]);
    Ok(data)
}

/// Reads such a list. Any program can put anything there, so nothing about it is certain.
fn parse(data: &[u8]) -> Option<Vec<PathBuf>> {
    let number = |offset| read(data, offset).map(u32::from_ne_bytes);
    let start = number(offset_of!(DROPFILES, pFiles))? as usize;
    let is_wide = number(offset_of!(DROPFILES, fWide))? != 0;
    if start < size_of::<DROPFILES>() || !is_wide {
        return None;
    }
    let units = data.get(start..)?.as_chunks().0.iter();
    let units: Vec<u16> = units.map(|unit| u16::from_ne_bytes(*unit)).collect();
    let mut items = Vec::new();
    let mut rest = &units[..];
    loop {
        let len = rest.iter().position(|unit| *unit == 0)?;
        if len == 0 {
            return Some(items);
        }
        let item = PathBuf::from(OsString::from_wide(&rest[..len]));
        if !is_file_path(&item) {
            return None;
        }
        items.push(item);
        rest = &rest[len + 1..];
    }
}

/// Whether a path starts at a drive or a share, and not at a device or somewhere unknown.
fn is_file_path(path: &Path) -> bool {
    let is_device = matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::DeviceNS(_))
    );
    path.is_absolute() && !is_device
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(paths: &[&str]) -> Vec<PathBuf> {
        paths.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn a_list_comes_back_as_it_was() {
        let mut items = paths(&[r"C:\tệp.txt", r"\\server\share\a.", r"\\?\C:\NUL"]);
        items.push(OsString::from_wide(&[67, 58, 92, 0xD800]).into());
        assert_eq!(parse(&drop_files(&items).unwrap()), Some(items));
        assert_eq!(parse(&drop_files(&[]).unwrap()), Some(vec![]));
        let null = drop_files(&paths(&["C:\\a\0b"]));
        assert_eq!(null, Err(ClipError::Broken));
    }

    #[test]
    fn untrusted_data_is_checked() {
        let good = drop_files(&paths(&[r"C:\a", r"C:\b"])).unwrap();
        for len in 0..good.len() {
            assert_eq!(parse(&good[..len]), None, "cut to {len}");
        }
        for start in [0, 19, good.len() as u32, u32::MAX] {
            let mut bad = good.clone();
            bad[..4].copy_from_slice(&start.to_ne_bytes());
            assert_eq!(parse(&bad), None, "starts at {start}");
        }
        for path in ["a", r"C:a", r"\a", r"\\.\PhysicalDrive0"] {
            let bad = drop_files(&paths(&[r"C:\a", path])).unwrap();
            assert_eq!(parse(&bad), None, "{path}");
        }
        let mut narrow = good;
        let wide = offset_of!(DROPFILES, fWide);
        narrow[wide..wide + 4].fill(0);
        assert_eq!(parse(&narrow), None);
    }

    #[test]
    fn only_a_clear_wish_to_move_moves() {
        for (effect, expected) in [
            (vec![2, 0, 0, 0], Intent::Move),
            (vec![5, 0, 0, 0], Intent::Copy),
            (vec![3, 0, 0, 0], Intent::Copy),
            (vec![0, 0, 0, 0], Intent::Copy),
            (vec![2], Intent::Copy),
        ] {
            assert_eq!(intent(&effect), expected, "{effect:?}");
        }
    }
}
