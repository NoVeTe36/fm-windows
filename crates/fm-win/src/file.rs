use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, Prefix};

use fm_engine::ops::{Facts, FileId, Kind, OpError};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_BAD_NET_NAME, ERROR_BAD_NETPATH,
    ERROR_BAD_PATHNAME, ERROR_DEV_NOT_EXIST, ERROR_DEVICE_NOT_CONNECTED, ERROR_DEVICE_REMOVED,
    ERROR_DIR_NOT_EMPTY, ERROR_DISK_FULL, ERROR_DISK_QUOTA_EXCEEDED, ERROR_FILE_EXISTS,
    ERROR_FILE_INVALID, ERROR_FILE_NOT_FOUND, ERROR_FILE_TOO_LARGE, ERROR_FILENAME_EXCED_RANGE,
    ERROR_HANDLE_DISK_FULL, ERROR_HOST_UNREACHABLE, ERROR_INVALID_FUNCTION, ERROR_INVALID_NAME,
    ERROR_INVALID_PARAMETER, ERROR_LOCK_VIOLATION, ERROR_LOGON_FAILURE, ERROR_NETNAME_DELETED,
    ERROR_NETWORK_UNREACHABLE, ERROR_NO_MEDIA_IN_DRIVE, ERROR_NO_NET_OR_BAD_PATH,
    ERROR_NO_SUCH_DEVICE, ERROR_NOT_READY, ERROR_NOT_SAME_DEVICE, ERROR_NOT_SUPPORTED,
    ERROR_PATH_NOT_FOUND, ERROR_PRIVILEGE_NOT_HELD, ERROR_SEM_TIMEOUT, ERROR_SHARING_VIOLATION,
    ERROR_UNEXP_NET_ERR, ERROR_USER_MAPPED_FILE, HANDLE, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO,
    FILE_CREATION_DISPOSITION, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_ID_INFO, FILE_INFO_BY_HANDLE_CLASS, FILE_SHARE_MODE, FILE_STANDARD_INFO,
    FileAttributeTagInfo, FileBasicInfo, FileDispositionInfo, FileDispositionInfoEx, FileIdInfo,
    FileStandardInfo, GetDriveTypeW, GetFileInformationByHandleEx, OPEN_EXISTING,
    SetFileInformationByHandle,
};
use windows::Win32::System::WindowsProgramming::DRIVE_NO_ROOT_DIR;
use windows::core::HSTRING;

use crate::path::verbatim;

/// Set in the tag of every reparse point that stands for something else. Others, such as
/// those of files kept online, are still the file itself.
const NAME_SURROGATE: u32 = 0x2000_0000;

/// An open file, folder or link.
pub(crate) struct File(OwnedHandle);

impl File {
    /// Opens the thing itself, also when it is a link.
    pub(crate) fn open(path: &Path, access: u32, share: FILE_SHARE_MODE) -> Result<Self, OpError> {
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        Self::open_with(path, access, share, OPEN_EXISTING, flags)
    }

    pub(crate) fn open_with(
        path: &Path,
        access: u32,
        share: FILE_SHARE_MODE,
        disposition: FILE_CREATION_DISPOSITION,
        flags: FILE_FLAGS_AND_ATTRIBUTES,
    ) -> Result<Self, OpError> {
        let name = wide(path)?;
        // SAFETY: The path is null-terminated and outlives the call.
        let handle = unsafe { CreateFileW(&name, access, share, None, disposition, flags, None) };
        handle
            // SAFETY: Windows just opened it for this call.
            .map(|handle| unsafe { Self::from_handle(handle) })
            .map_err(|error| path_error(error, path))
    }

    /// Takes over an open handle.
    ///
    /// # Safety
    ///
    /// The handle is open, and nothing else closes it.
    pub(crate) unsafe fn from_handle(handle: HANDLE) -> Self {
        // SAFETY: The caller promises both.
        Self(unsafe { OwnedHandle::from_raw_handle(handle.0) })
    }

    /// Open for as long as this file is.
    pub(crate) fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub(crate) fn read<T: Info>(&self) -> windows::core::Result<T> {
        let mut info = T::default();
        // SAFETY: The handle is open, and the pointer and size describe `info`, which has
        // the type that belongs to the class.
        unsafe {
            GetFileInformationByHandleEx(
                self.handle(),
                T::CLASS,
                (&raw mut info).cast(),
                size_of::<T>() as u32,
            )
        }?;
        Ok(info)
    }

    pub(crate) fn write<T: Info>(&self, info: &T) -> windows::core::Result<()> {
        // SAFETY: The handle is open, and the pointer and size describe `info`, which has
        // the type that belongs to the class.
        unsafe {
            SetFileInformationByHandle(
                self.handle(),
                T::CLASS,
                std::ptr::from_ref(info).cast(),
                size_of::<T>() as u32,
            )
        }
    }

    pub(crate) fn facts(&self) -> Result<Facts, OpError> {
        let basic: FILE_BASIC_INFO = self.read().map_err(op_error)?;
        let standard: FILE_STANDARD_INFO = self.read().map_err(op_error)?;
        let mut tag = 0;
        if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            let info: FILE_ATTRIBUTE_TAG_INFO = self.read().map_err(op_error)?;
            tag = info.ReparseTag;
        }
        Ok(facts(
            self.id(),
            basic.FileAttributes,
            tag,
            standard.EndOfFile,
            basic.LastWriteTime,
        ))
    }

    /// The number of the file, where the file system has such numbers.
    pub(crate) fn id(&self) -> Option<FileId> {
        let info: FILE_ID_INFO = self.read().ok()?;
        file_id(info.VolumeSerialNumber, info.FileId.Identifier)
    }

    /// Erases what is open here, which needs the `DELETE` access. What cannot do it at once
    /// does it when this is closed. For a read-only file, some drives also need
    /// `FILE_WRITE_ATTRIBUTES`.
    pub(crate) fn erase(self) -> Result<(), OpError> {
        let flags = FILE_DISPOSITION_FLAG_DELETE.0
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0;
        let at_once = self.write(&FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_INFO_EX_FLAGS(flags),
        });
        match at_once {
            Err(error) if is_unknown(&error) => {}
            other => return other.map_err(op_error),
        }
        let basic: FILE_BASIC_INFO = self.read().map_err(op_error)?;
        let is_read_only = basic.FileAttributes & FILE_ATTRIBUTE_READONLY.0 != 0;
        if is_read_only {
            self.set_attributes(basic.FileAttributes & !FILE_ATTRIBUTE_READONLY.0)?;
        }
        let erased = self.write(&FILE_DISPOSITION_INFO { DeleteFile: true });
        if erased.is_err() && is_read_only {
            // It stays, so it should stay as it was.
            let _ = self.set_attributes(basic.FileAttributes);
        }
        erased.map_err(op_error)
    }

    /// Changes the attributes and none of the times.
    pub(crate) fn set_attributes(&self, attributes: u32) -> Result<(), OpError> {
        let info = FILE_BASIC_INFO {
            // Zero would mean to leave them as they are.
            FileAttributes: match attributes {
                0 => FILE_ATTRIBUTE_NORMAL.0,
                attributes => attributes,
            },
            ..Default::default()
        };
        self.write(&info).map_err(op_error)
    }
}

/// A structure that Windows fills or reads for its class of information.
pub(crate) trait Info: Default {
    const CLASS: FILE_INFO_BY_HANDLE_CLASS;
}

macro_rules! infos {
    ($($info:ty: $class:expr;)*) => {
        $(impl Info for $info {
            const CLASS: FILE_INFO_BY_HANDLE_CLASS = $class;
        })*
    };
}

infos! {
    FILE_ATTRIBUTE_TAG_INFO: FileAttributeTagInfo;
    FILE_BASIC_INFO: FileBasicInfo;
    FILE_DISPOSITION_INFO: FileDispositionInfo;
    FILE_DISPOSITION_INFO_EX: FileDispositionInfoEx;
    FILE_ID_INFO: FileIdInfo;
    FILE_STANDARD_INFO: FileStandardInfo;
}

pub(crate) fn facts(
    id: Option<FileId>,
    attributes: u32,
    reparse_tag: u32,
    size: i64,
    modified: i64,
) -> Facts {
    let is_link =
        attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && reparse_tag & NAME_SURROGATE != 0;
    let kind = if is_link {
        Kind::Link
    } else if attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        Kind::Folder
    } else {
        Kind::File
    };
    Facts {
        id,
        kind,
        size: match kind {
            Kind::File => u64::try_from(size).unwrap_or(0),
            Kind::Folder | Kind::Link => 0,
        },
        modified,
        attributes,
    }
}

/// All zeros and all ones are how file systems say that they have no number.
pub(crate) fn file_id(volume: u64, id: [u8; 16]) -> Option<FileId> {
    let file = u128::from_le_bytes(id);
    let is_number = file != 0 && file != u128::MAX && file != u128::from(u64::MAX);
    is_number.then_some(FileId { volume, file })
}

/// The path as Windows takes it literally.
pub(crate) fn wide(path: &Path) -> Result<HSTRING, OpError> {
    if path.as_os_str().encode_wide().any(|unit| unit == 0) {
        // Windows would stop reading there and mean something else.
        return Err(OpError::NameNotAllowed);
    }
    Ok(HSTRING::from(verbatim(path)))
}

/// Whether an error means that the drive does not know the question.
pub(crate) fn is_unknown(error: &windows::core::Error) -> bool {
    matches!(
        WIN32_ERROR::from_error(error),
        Some(ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION)
    )
}

/// What went wrong with `path`. Once a drive was pulled out, Windows says only that nothing
/// is there.
pub(crate) fn path_error(error: windows::core::Error, path: &Path) -> OpError {
    match op_error(error) {
        OpError::NotFound if is_drive_gone(path) => OpError::Disconnected,
        error => error,
    }
}

fn is_drive_gone(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            let root = HSTRING::from(format!(r"{}:\", char::from(letter)));
            // SAFETY: The path is null-terminated and outlives the call.
            unsafe { GetDriveTypeW(&root) == DRIVE_NO_ROOT_DIR }
        }
        // Servers have errors of their own for that.
        _ => false,
    }
}

pub(crate) fn op_error(error: windows::core::Error) -> OpError {
    let Some(code) = WIN32_ERROR::from_error(&error) else {
        return OpError::Other {
            code: error.code().0 as u32,
        };
    };
    match code {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => OpError::NotFound,
        ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS => OpError::Exists,
        ERROR_ACCESS_DENIED | ERROR_LOGON_FAILURE | ERROR_PRIVILEGE_NOT_HELD => {
            OpError::AccessDenied
        }
        ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_USER_MAPPED_FILE => OpError::InUse,
        ERROR_DISK_FULL | ERROR_HANDLE_DISK_FULL | ERROR_DISK_QUOTA_EXCEEDED => OpError::DiskFull,
        ERROR_BAD_NETPATH
        | ERROR_BAD_NET_NAME
        | ERROR_NETNAME_DELETED
        | ERROR_NETWORK_UNREACHABLE
        | ERROR_HOST_UNREACHABLE
        | ERROR_NO_NET_OR_BAD_PATH
        | ERROR_DEV_NOT_EXIST
        | ERROR_DEVICE_NOT_CONNECTED
        | ERROR_DEVICE_REMOVED
        | ERROR_NO_SUCH_DEVICE
        | ERROR_UNEXP_NET_ERR
        | ERROR_SEM_TIMEOUT
        | ERROR_FILE_INVALID
        | ERROR_NO_MEDIA_IN_DRIVE
        | ERROR_NOT_READY => OpError::Disconnected,
        ERROR_NOT_SAME_DEVICE => OpError::OtherVolume,
        ERROR_FILE_TOO_LARGE => OpError::TooLarge,
        ERROR_INVALID_NAME | ERROR_BAD_PATHNAME | ERROR_FILENAME_EXCED_RANGE => {
            OpError::NameNotAllowed
        }
        ERROR_DIR_NOT_EMPTY => OpError::NotEmpty,
        ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION => OpError::NotSupported,
        WIN32_ERROR(code) => OpError::Other { code },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_stands_for_something_else_is_a_link() {
        const REPARSE: u32 = FILE_ATTRIBUTE_REPARSE_POINT.0;
        const FOLDER: u32 = FILE_ATTRIBUTE_DIRECTORY.0;
        for (attributes, tag, kind) in [
            (0, 0, Kind::File),
            (FOLDER, 0, Kind::Folder),
            // A junction, a symbolic link, and one made by Linux.
            (FOLDER | REPARSE, 0xA000_0003, Kind::Link),
            (REPARSE, 0xA000_000C, Kind::Link),
            (REPARSE, 0xA000_001D, Kind::Link),
            // Kept online by OneDrive, and saved only once by Windows Server.
            (REPARSE, 0x9000_001A, Kind::File),
            (FOLDER | REPARSE, 0x9000_001A, Kind::Folder),
            (REPARSE, 0x8000_0013, Kind::File),
            // Without the attribute the tag means nothing.
            (0, 0xA000_0003, Kind::File),
        ] {
            assert_eq!(facts(None, attributes, tag, 1, 1).kind, kind, "{tag:x}");
        }
    }

    #[test]
    fn a_missing_number_is_not_a_number() {
        let mut ones = [0; 16];
        ones[..8].fill(0xff);
        for id in [[0; 16], [0xff; 16], ones] {
            assert_eq!(file_id(1, id), None);
        }
        assert!(file_id(1, [1; 16]).is_some());
    }
}
