use std::mem::offset_of;
use std::ops::ControlFlow;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, Prefix};

use fm_core::{EntryTable, Location, RawEntry, TableFull};
use fm_engine::{DirSource, ListError, ui_thread};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_BAD_NET_NAME, ERROR_BAD_NETPATH, ERROR_BAD_PATHNAME,
    ERROR_DEV_NOT_EXIST, ERROR_DEVICE_NOT_CONNECTED, ERROR_DIRECTORY, ERROR_FILE_NOT_FOUND,
    ERROR_HOST_UNREACHABLE, ERROR_INVALID_NAME, ERROR_LOGON_FAILURE, ERROR_NETNAME_DELETED,
    ERROR_NETWORK_UNREACHABLE, ERROR_NO_MORE_FILES, ERROR_NO_NET_OR_BAD_PATH, ERROR_NOT_READY,
    ERROR_PATH_NOT_FOUND, ERROR_SEM_TIMEOUT, ERROR_UNEXP_NET_ERR, HANDLE, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAGS_AND_ATTRIBUTES, FILE_FULL_DIR_INFO, FILE_LIST_DIRECTORY,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileBasicInfo, FileFullDirectoryInfo,
    GetFileInformationByHandleEx, OPEN_EXISTING,
};
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
use windows::core::HSTRING;

use crate::drives::{drives, is_near};
use crate::path::verbatim;

/// Room for a few hundred entries. Windows needs it aligned to 8 bytes, hence `u64`.
const BUFFER_LEN: usize = 64 * 1024 / size_of::<u64>();

/// Reads folders with one system call per few hundred entries.
///
/// It never opens the files themselves, so files kept online only are not downloaded.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsSource;

impl DirSource for WindowsSource {
    fn list(
        &self,
        at: &Location,
        batch: &mut dyn FnMut(EntryTable) -> ControlFlow<()>,
    ) -> Result<(), ListError> {
        ui_thread::assert_not_here();
        no_dialogs();
        match at {
            Location::Drives => drives(batch).map_err(too_many),
            Location::Folder(path) => list_folder(path, batch),
        }
    }

    fn is_near(&self, path: &Path) -> bool {
        ui_thread::assert_not_here();
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => is_near(letter.into()),
            _ => false,
        }
    }
}

/// Keeps Windows from showing a box when, for example, a card reader is empty. That is an
/// answer for the list.
pub(crate) fn no_dialogs() {
    // SAFETY: Changes a setting of the current thread and nothing else. If it fails,
    // Windows may show that dialog box, which is no reason to give up.
    let _ = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, None) };
}

/// An open folder, closed when dropped.
pub(crate) struct Folder(HANDLE);

impl Folder {
    /// Opens a folder, with `flags` besides those every folder needs.
    pub(crate) fn open(path: &Path, flags: FILE_FLAGS_AND_ATTRIBUTES) -> Result<Self, ListError> {
        let has_null = path.as_os_str().encode_wide().any(|unit| unit == 0);
        if has_null {
            // Windows would stop reading there and open something else.
            return Err(ListError::NotFound);
        }
        // SAFETY: The path is null-terminated and outlives the call.
        let handle = unsafe {
            CreateFileW(
                &HSTRING::from(verbatim(path)),
                FILE_LIST_DIRECTORY.0,
                // Others may rename or delete the folder while it is open here.
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | flags,
                None,
            )
        };
        handle.map(Self).map_err(list_error)
    }

    /// The handle, open for as long as this folder is.
    pub(crate) fn handle(&self) -> HANDLE {
        self.0
    }

    fn is_folder(&self) -> windows::core::Result<bool> {
        let mut info = FILE_BASIC_INFO::default();
        // SAFETY: The handle is open, and the pointer and size describe `info`.
        unsafe {
            GetFileInformationByHandleEx(
                self.0,
                FileBasicInfo,
                (&raw mut info).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        }?;
        Ok(info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0)
    }

    /// Reads the next entries into `buffer`, or returns `false` after the last.
    fn read(&self, buffer: &mut [u64]) -> windows::core::Result<bool> {
        // SAFETY: The handle is open, and the pointer and size describe `buffer`, which is
        // aligned to 8 bytes as the entries need.
        let read = unsafe {
            GetFileInformationByHandleEx(
                self.0,
                FileFullDirectoryInfo,
                buffer.as_mut_ptr().cast(),
                size_of_val(buffer) as u32,
            )
        };
        match read {
            Ok(()) => Ok(true),
            Err(error) if error == ERROR_NO_MORE_FILES.into() => Ok(false),
            Err(error) => Err(error),
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // SAFETY: The handle came from `CreateFileW` and nothing else closes it.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn list_folder(
    path: &Path,
    batch: &mut dyn FnMut(EntryTable) -> ControlFlow<()>,
) -> Result<(), ListError> {
    let folder = Folder::open(path, FILE_FLAGS_AND_ATTRIBUTES(0))?;
    let mut buffer = vec![0_u64; BUFFER_LEN];
    let mut is_first = true;
    loop {
        match folder.read(&mut buffer) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            // The root of an empty drive has no `.`, and says so in its own way.
            Err(error) if is_first && error == ERROR_FILE_NOT_FOUND.into() => return Ok(()),
            Err(_) if is_first && folder.is_folder() == Ok(false) => {
                return Err(ListError::NotAFolder);
            }
            Err(error) => return Err(list_error(error)),
        }
        is_first = false;
        let entries = parse(bytes(&buffer)).map_err(too_many)?;
        if !entries.is_empty() && batch(entries).is_break() {
            return Ok(());
        }
    }
}

pub(crate) fn bytes(buffer: &[u64]) -> &[u8] {
    // SAFETY: Any `u64` is eight valid bytes, and the slice covers exactly the same memory
    // for the same lifetime.
    unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast(), size_of_val(buffer)) }
}

/// Reads a chain of `FILE_FULL_DIR_INFO`, leaving out `.` and `..`.
///
/// Stops at anything that points outside of `buffer`: network drives pass on what a
/// server sent.
fn parse(buffer: &[u8]) -> Result<EntryTable, TableFull> {
    let mut table = EntryTable::default();
    let mut name = Vec::new();
    let mut rest = Some(buffer);
    while let Some(entry) = rest {
        let u32_at = |offset| read(entry, offset).map(u32::from_ne_bytes);
        let i64_at = |offset| read(entry, offset).map(i64::from_ne_bytes);
        let (Some(next), Some(modified), Some(size), Some(attributes), Some(name_len), Some(ea)) = (
            u32_at(offset_of!(FILE_FULL_DIR_INFO, NextEntryOffset)),
            i64_at(offset_of!(FILE_FULL_DIR_INFO, LastWriteTime)),
            i64_at(offset_of!(FILE_FULL_DIR_INFO, EndOfFile)),
            u32_at(offset_of!(FILE_FULL_DIR_INFO, FileAttributes)),
            u32_at(offset_of!(FILE_FULL_DIR_INFO, FileNameLength)),
            u32_at(offset_of!(FILE_FULL_DIR_INFO, EaSize)),
        ) else {
            break;
        };
        let name_start = offset_of!(FILE_FULL_DIR_INFO, FileName);
        let Some(name_bytes) = entry
            .get(name_start..)
            .and_then(|tail| tail.get(..name_len as usize))
        else {
            break;
        };
        name.clear();
        name.extend(
            name_bytes
                .as_chunks()
                .0
                .iter()
                .map(|unit| u16::from_ne_bytes(*unit)),
        );
        let dot = u16::from(b'.');
        if name != [dot] && name != [dot, dot] {
            let is_reparse_point = attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0;
            table.push(RawEntry {
                name: &name,
                size: u64::try_from(size).unwrap_or(0),
                modified,
                attributes,
                // Windows reuses the field for the reparse tag.
                reparse_tag: if is_reparse_point { ea } else { 0 },
                drive: None,
            })?;
        }
        rest = match next {
            0 => None,
            next => entry.get(next as usize..),
        };
    }
    Ok(table)
}

pub(crate) fn read<const N: usize>(entry: &[u8], offset: usize) -> Option<[u8; N]> {
    entry.get(offset..)?.first_chunk().copied()
}

fn too_many(_: TableFull) -> ListError {
    ListError::Other {
        code: windows::Win32::Foundation::ERROR_NOT_ENOUGH_MEMORY.0,
    }
}

pub(crate) fn list_error(error: windows::core::Error) -> ListError {
    match WIN32_ERROR::from_error(&error) {
        Some(
            ERROR_FILE_NOT_FOUND
            | ERROR_PATH_NOT_FOUND
            | ERROR_INVALID_NAME
            | ERROR_BAD_PATHNAME
            | ERROR_DEVICE_NOT_CONNECTED,
        ) => ListError::NotFound,
        Some(ERROR_ACCESS_DENIED | ERROR_LOGON_FAILURE) => ListError::AccessDenied,
        Some(ERROR_DIRECTORY) => ListError::NotAFolder,
        Some(
            ERROR_BAD_NETPATH
            | ERROR_BAD_NET_NAME
            | ERROR_NETNAME_DELETED
            | ERROR_NETWORK_UNREACHABLE
            | ERROR_HOST_UNREACHABLE
            | ERROR_NO_NET_OR_BAD_PATH
            | ERROR_DEV_NOT_EXIST
            | ERROR_UNEXP_NET_ERR
            | ERROR_SEM_TIMEOUT
            | ERROR_NOT_READY,
        ) => ListError::Unreachable,
        Some(WIN32_ERROR(code)) => ListError::Other { code },
        None => ListError::Other {
            code: error.code().0 as u32,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One entry as Windows lays it out, padded to 8 bytes.
    fn entry(name: &str, attributes: u32, ea: u32, is_last: bool) -> Vec<u8> {
        let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_ne_bytes).collect();
        let start = offset_of!(FILE_FULL_DIR_INFO, FileName);
        let mut bytes = vec![0; (start + name.len()).next_multiple_of(8)];
        let next = if is_last { 0 } else { bytes.len() as u32 };
        bytes[..4].copy_from_slice(&next.to_ne_bytes());
        for (offset, value) in [
            (offset_of!(FILE_FULL_DIR_INFO, FileAttributes), attributes),
            (
                offset_of!(FILE_FULL_DIR_INFO, FileNameLength),
                name.len() as u32,
            ),
            (offset_of!(FILE_FULL_DIR_INFO, EaSize), ea),
        ] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        bytes[start..start + name.len()].copy_from_slice(&name);
        bytes
    }

    fn names(buffer: &[u8]) -> Vec<String> {
        let table = parse(buffer).unwrap();
        table.iter().map(|entry| entry.display_name()).collect()
    }

    #[test]
    fn entries_are_read_in_order_without_the_dots() {
        let buffer = [
            entry(".", 0x10, 0, false),
            entry("..", 0x10, 0, false),
            entry("a", 0, 0, false),
            entry("...", 0, 0, true),
        ]
        .concat();
        assert_eq!(names(&buffer), ["a", "..."]);
    }

    #[test]
    fn extended_attributes_are_not_taken_for_a_link() {
        let link = parse(&entry("a", 0x400, 0xA000_000C, true)).unwrap();
        assert!(link.get(0).unwrap().is_link());
        let file = parse(&entry("a", 0, 0xA000_000C, true)).unwrap();
        assert!(!file.get(0).unwrap().is_link());
    }

    #[test]
    fn a_chain_that_leaves_the_buffer_ends_there() {
        let mut buffer = [entry("a", 0, 0, false), entry("b", 0, 0, false)].concat();
        assert_eq!(names(&buffer), ["a", "b"]);

        let too_long = offset_of!(FILE_FULL_DIR_INFO, FileNameLength);
        buffer[too_long..too_long + 4].copy_from_slice(&u32::MAX.to_ne_bytes());
        assert_eq!(names(&buffer), [""; 0]);
        assert_eq!(names(&[]), [""; 0]);
    }
}
