use std::ffi::{OsStr, OsString};
use std::mem::offset_of;
use std::ops::ControlFlow;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use fm_engine::ops::{Copied, Disk, Facts, FileId, IfThere, Kind, Media, OpError, Volume};
use fm_engine::ui_thread;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_HANDLE_EOF, ERROR_NO_MORE_FILES};
use windows::Win32::Storage::FileSystem::{
    BusTypeUsb, CreateDirectoryW, DELETE, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_SYSTEM, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FULL_DIR_INFO,
    FILE_GENERIC_READ, FILE_ID_EXTD_DIR_INFO, FILE_INFO_BY_HANDLE_CLASS, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_REMOTE_PROTOCOL_INFO, FILE_RENAME_INFO, FILE_SHARE_DELETE,
    FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
    FileFullDirectoryInfo, FileIdExtdDirectoryInfo, FileRemoteProtocolInfo, FileRenameInfo,
    FileRenameInfoEx, FindClose, FindFirstStreamW, FindNextStreamW, FindStreamInfoStandard,
    GETFINALPATHNAMEBYHANDLE_FLAGS, GetDiskFreeSpaceExW, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, OPEN_EXISTING,
    SetFileInformationByHandle, VOLUME_NAME_DOS, VOLUME_NAME_GUID, WIN32_FIND_STREAM_DATA,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_QUERY,
    StorageDeviceSeekPenaltyProperty,
};
use windows::core::HSTRING;

use crate::copy::copy;
use crate::drives::query_bus;
use crate::file::{File, Info, facts, file_id, is_unknown, op_error, path_error, wide};
use crate::list::{bytes, no_dialogs, read};
use crate::small;

pub(crate) const SHARE_ALL: FILE_SHARE_MODE =
    FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0);

/// Room for a few hundred entries. Windows needs it aligned to 8 bytes, hence `u64`.
const BUFFER_LEN: usize = 64 * 1024 / size_of::<u64>();

/// Says in the information about a volume that files can have named streams.
const FILE_NAMED_STREAMS: u32 = 0x0004_0000;

/// What a program must not lose about a folder or link. The rest is up to the file system.
pub(crate) const KEPT_ATTRIBUTES: u32 = FILE_ATTRIBUTE_READONLY.0
    | FILE_ATTRIBUTE_HIDDEN.0
    | FILE_ATTRIBUTE_SYSTEM.0
    | FILE_ATTRIBUTE_ARCHIVE.0
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.0;

/// Changes real files. What it renames or erases, it first opens and compares, so that a
/// name that means another file by now does no harm.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsDisk;

/// Every method starts with this.
fn begin() {
    ui_thread::assert_not_here();
    no_dialogs();
}

impl Disk for WindowsDisk {
    fn facts(&self, path: &Path) -> Result<Facts, OpError> {
        begin();
        File::open(path, FILE_READ_ATTRIBUTES.0, SHARE_ALL)?.facts()
    }

    fn resolve(&self, folder: &Path) -> Result<PathBuf, OpError> {
        begin();
        let open = follow(folder, FILE_READ_ATTRIBUTES.0)?;
        // Some servers cannot say. Then the path has to do as it is.
        let path = final_path(&open, VOLUME_NAME_DOS);
        Ok(path.map_or_else(|| folder.to_owned(), PathBuf::from))
    }

    fn children(
        &self,
        folder: &Path,
        expected: &Facts,
        each: &mut dyn FnMut(OsString, Facts) -> ControlFlow<()>,
    ) -> Result<(), OpError> {
        begin();
        // The folder itself, so nothing is entered that became a link or another folder.
        let open = File::open(
            folder,
            FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0,
            SHARE_ALL,
        )?;
        let facts = open.facts()?;
        if facts.kind != Kind::Folder || !expected.is_still(&facts) {
            return Err(OpError::Changed);
        }
        let mut buffer = vec![0_u64; BUFFER_LEN];
        let own_id = open.id();
        // Only with the numbers does a listing say all that is needed later.
        let mut layout = Layout::Numbered { own_id };
        let mut is_first = true;
        loop {
            match read_some(&open, layout, &mut buffer) {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(error) if is_first && error == ERROR_FILE_NOT_FOUND.into() => return Ok(()),
                Err(error) if is_first && layout != Layout::Plain && is_unknown(&error) => {
                    layout = Layout::Plain;
                    continue;
                }
                Err(error) => return Err(op_error(error)),
            }
            is_first = false;
            if parse(bytes(&buffer), &mut layout, each)?.is_break() {
                return Ok(());
            }
        }
    }

    fn volume(&self, folder: &Path) -> Result<Volume, OpError> {
        begin();
        let open = follow(folder, FILE_READ_ATTRIBUTES.0)?;
        let (mut serial, mut flags, mut name) = (0, 0, [0; 32]);
        // SAFETY: The handle is open, and the pointers are valid during the call.
        unsafe {
            GetVolumeInformationByHandleW(
                open.handle(),
                None,
                Some(&raw mut serial),
                None,
                Some(&raw mut flags),
                Some(&mut name),
            )
        }
        .map_err(op_error)?;
        let name = HSTRING::from_wide(name.split(|unit| *unit == 0).next().unwrap_or_default());
        let mut path = wide(folder)?.to_os_string();
        let mut free = 0;
        if !path.as_encoded_bytes().ends_with(b"\\") {
            path.push("\\");
        }
        // SAFETY: The path is null-terminated, and `free` is valid during the call.
        unsafe { GetDiskFreeSpaceExW(&HSTRING::from(path), Some(&raw mut free), None, None) }
            .map_err(|error| path_error(error, folder))?;
        Ok(Volume {
            id: open.id().map_or(u64::from(serial), |id| id.volume),
            free,
            largest_file: match name.to_string_lossy().as_str() {
                "FAT" | "FAT32" => u64::from(u32::MAX),
                _ => u64::MAX,
            },
            keeps_streams: flags & FILE_NAMED_STREAMS != 0,
            media: media(&open),
        })
    }

    fn has_extra_streams(&self, path: &Path) -> Result<bool, OpError> {
        begin();
        let name = wide(path)?;
        let mut stream = WIN32_FIND_STREAM_DATA::default();
        // SAFETY: The path is null-terminated, and `stream` has the type for this level.
        let found = unsafe {
            FindFirstStreamW(
                &name,
                FindStreamInfoStandard,
                (&raw mut stream).cast(),
                None,
            )
        };
        let search = match found {
            Ok(search) => search,
            Err(error) if error == ERROR_HANDLE_EOF.into() || is_unknown(&error) => {
                return Ok(false);
            }
            Err(error) => return Err(path_error(error, path)),
        };
        let result = loop {
            if is_extra(&stream.cStreamName) {
                break Ok(true);
            }
            // SAFETY: The search is open, and `stream` has the type for its level.
            match unsafe { FindNextStreamW(search, (&raw mut stream).cast()) } {
                Ok(()) => {}
                Err(error) if error == ERROR_HANDLE_EOF.into() => break Ok(false),
                Err(error) => break Err(op_error(error)),
            }
        };
        // SAFETY: The search was opened above and nothing else closes it.
        let _ = unsafe { FindClose(search) };
        result
    }

    fn copy(
        &self,
        from: &Path,
        temp: &Path,
        on: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<Box<dyn Copied>, OpError> {
        begin();
        copy(from, temp, on)
    }

    fn copy_in_place(&self, from: &Path, to: &Path) -> Result<Option<Facts>, OpError> {
        begin();
        small::copy_in_place(from, to)
    }

    fn make_folder(&self, path: &Path) -> Result<(), OpError> {
        begin();
        // SAFETY: The path is null-terminated and outlives the call.
        unsafe { CreateDirectoryW(&wide(path)?, None) }.map_err(|error| path_error(error, path))
    }

    fn finish_folder(&self, from: &Path, to: &Path) -> Result<(), OpError> {
        begin();
        let from = File::open(from, FILE_READ_ATTRIBUTES.0, SHARE_ALL)?;
        let info: FILE_BASIC_INFO = from.read().map_err(op_error)?;
        let access = FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES;
        let to = File::open(to, access.0, SHARE_ALL)?;
        let current: FILE_BASIC_INFO = to.read().map_err(op_error)?;
        let kept = current.FileAttributes & !KEPT_ATTRIBUTES;
        to.write(&FILE_BASIC_INFO {
            FileAttributes: kept | info.FileAttributes & KEPT_ATTRIBUTES,
            ChangeTime: 0,
            ..info
        })
        .map_err(op_error)
    }

    fn rename(
        &self,
        from: &Path,
        expected: &Facts,
        to: &Path,
        there: IfThere,
    ) -> Result<(), OpError> {
        begin();
        let file = File::open(from, DELETE.0 | FILE_READ_ATTRIBUTES.0, SHARE_ALL)?;
        if !expected.is_still(&file.facts()?) {
            return Err(OpError::Changed);
        }
        put(&file, to, there)
    }

    fn remove(&self, path: &Path, expected: &Facts) -> Result<(), OpError> {
        begin();
        let mut access = DELETE | FILE_READ_ATTRIBUTES;
        if expected.attributes & FILE_ATTRIBUTE_READONLY.0 != 0 {
            access |= FILE_WRITE_ATTRIBUTES;
        }
        let file = File::open(path, access.0, SHARE_ALL)?;
        if !expected.is_still(&file.facts()?) {
            return Err(OpError::Changed);
        }
        file.erase()
    }
}

/// Gives an open file another path on its drive.
pub(crate) fn put(file: &File, to: &Path, there: IfThere) -> Result<(), OpError> {
    let new = wide(to)?;
    let IfThere::Replace(theirs) = there else {
        return rename(file, &new, false, 0).map_err(|error| path_error(error, to));
    };
    // Nobody can write to the old file while it is compared and replaced.
    let old = File::open(to, FILE_GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_DELETE);
    let old = match old {
        Err(OpError::NotFound) => return Err(OpError::Changed),
        old => old?,
    };
    if !theirs.is_still(&old.facts()?) {
        return Err(OpError::Changed);
    }
    const REPLACE: u32 = 1;
    const POSIX_SEMANTICS: u32 = 2;
    match rename(file, &new, true, REPLACE | POSIX_SEMANTICS) {
        Err(error) if is_unknown(&error) => {
            // This kind of drive replaces only what nobody has open.
            drop(old);
            rename(file, &new, false, REPLACE).map_err(|error| path_error(error, to))
        }
        renamed => renamed.map_err(|error| path_error(error, to)),
    }
}

/// Opens the folder that a path leads to, through every link.
fn follow(folder: &Path, access: u32) -> Result<File, OpError> {
    File::open_with(
        folder,
        access,
        SHARE_ALL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
    )
}

fn final_path(file: &File, form: GETFINALPATHNAMEBYHANDLE_FLAGS) -> Option<OsString> {
    let mut path = vec![0; 1024];
    loop {
        // SAFETY: The handle is open.
        let len = unsafe { GetFinalPathNameByHandleW(file.handle(), &mut path, form) } as usize;
        match path.get(..len) {
            Some([]) => return None,
            Some(path) => return Some(OsString::from_wide(path)),
            // Too long, and then `len` is the room it needs.
            None => path.resize(len, 0),
        }
    }
}

/// Asks Windows to give an open file another path.
fn rename(file: &File, to: &HSTRING, is_extended: bool, flags: u32) -> windows::core::Result<()> {
    let len = offset_of!(FILE_RENAME_INFO, FileName) + (to.len() + 1) * size_of::<u16>();
    let len = len.max(size_of::<FILE_RENAME_INFO>());
    let mut buffer = vec![0_u64; len.div_ceil(size_of::<u64>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: `buffer` is aligned to 8 bytes as the structure needs, and has room for it and
    // for the name with its null.
    unsafe {
        (*info).Anonymous.Flags = flags;
        (*info).FileNameLength = (to.len() * size_of::<u16>()) as u32;
        let name = (&raw mut (*info).FileName).cast::<u16>();
        name.copy_from_nonoverlapping(to.as_ptr(), to.len());
    }
    let class = if is_extended {
        FileRenameInfoEx
    } else {
        FileRenameInfo
    };
    // SAFETY: The handle is open, and the pointer and size describe `buffer`.
    unsafe { SetFileInformationByHandle(file.handle(), class, info.cast(), len as u32) }
}

/// Whether a stream is more than the content and the mark of a download.
fn is_extra(name: &[u16]) -> bool {
    let end = name.iter().position(|unit| *unit == 0);
    let name = String::from_utf16_lossy(&name[..end.unwrap_or(name.len())]);
    !name.eq_ignore_ascii_case("::$DATA") && !name.eq_ignore_ascii_case(":Zone.Identifier:$DATA")
}

impl Info for FILE_REMOTE_PROTOCOL_INFO {
    const CLASS: FILE_INFO_BY_HANDLE_CLASS = FileRemoteProtocolInfo;
}

/// Whether a folder is on another computer, also when a link on the way leads there.
pub(crate) fn is_remote(folder: &Path) -> Result<bool, OpError> {
    let open = follow(folder, FILE_READ_ATTRIBUTES.0)?;
    Ok(open.read::<FILE_REMOTE_PROTOCOL_INFO>().is_ok())
}

/// How the drive below an open folder likes to be used.
fn media(folder: &File) -> Media {
    if folder.read::<FILE_REMOTE_PROTOCOL_INFO>().is_ok() {
        return Media::Network;
    }
    let Some(device) = final_path(folder, VOLUME_NAME_GUID).and_then(|path| device_of(&path))
    else {
        return Media::Unknown;
    };
    // No access at all: enough to ask, and needs no administrator.
    let flags = Default::default();
    let Ok(device) = File::open_with(&device, 0, SHARE_ALL, OPEN_EXISTING, flags) else {
        return Media::Unknown;
    };
    if query_bus(device.handle()).is_none_or(|bus| bus == BusTypeUsb) {
        return Media::Unknown;
    }
    match has_seek_penalty(&device) {
        Some(true) => Media::Spinning,
        Some(false) => Media::Solid,
        None => Media::Unknown,
    }
}

/// The name of the volume in `\\?\Volume{…}\folder`, without anything after it.
fn device_of(path: &OsStr) -> Option<PathBuf> {
    let units: Vec<u16> = path.encode_wide().collect();
    let start = r"\\?\".len();
    let len = units
        .get(start..)?
        .iter()
        .position(|unit| *unit == u16::from(b'\\'))?;
    Some(OsString::from_wide(&units[..start + len]).into())
}

fn has_seek_penalty(device: &File) -> Option<bool> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        ..Default::default()
    };
    let mut answer = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut len = 0;
    // SAFETY: The handle is open, and the pointers and sizes describe `query` and `answer`.
    unsafe {
        DeviceIoControl(
            device.handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of_val(&query) as u32,
            Some((&raw mut answer).cast()),
            size_of_val(&answer) as u32,
            Some(&raw mut len),
            None,
        )
    }
    .ok()?;
    (len as usize >= size_of_val(&answer)).then_some(answer.IncursSeekPenalty)
}

/// How the entries of a listing look.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// Each entry has the number of its file. `own_id` is that of the folder itself.
    Numbered {
        own_id: Option<FileId>,
    },
    Plain,
}

/// Reads the next entries into `buffer`, or returns `false` after the last.
fn read_some(folder: &File, layout: Layout, buffer: &mut [u64]) -> windows::core::Result<bool> {
    let class = match layout {
        Layout::Numbered { .. } => FileIdExtdDirectoryInfo,
        Layout::Plain => FileFullDirectoryInfo,
    };
    // SAFETY: The handle is open, and the pointer and size describe `buffer`, which is
    // aligned to 8 bytes as the entries need.
    let read = unsafe {
        GetFileInformationByHandleEx(
            folder.handle(),
            class,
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

/// Hands over a chain of entries, leaving out `.` and `..`.
///
/// Numbers count only if `.` has the one that the folder really has: some servers number
/// listings in another way than files.
fn parse(
    buffer: &[u8],
    layout: &mut Layout,
    each: &mut dyn FnMut(OsString, Facts) -> ControlFlow<()>,
) -> Result<ControlFlow<()>, OpError> {
    let is_numbered = matches!(layout, Layout::Numbered { .. });
    let mut rest = Some(buffer);
    while let Some(entry) = rest {
        let u32_at = |offset| read(entry, offset).map(u32::from_ne_bytes);
        let i64_at = |offset| read(entry, offset).map(i64::from_ne_bytes);
        // The first fields are the same in both structures.
        let (Some(next), Some(modified), Some(size), Some(attributes), Some(name_len), Some(ea)) = (
            u32_at(offset_of!(FILE_FULL_DIR_INFO, NextEntryOffset)),
            i64_at(offset_of!(FILE_FULL_DIR_INFO, LastWriteTime)),
            i64_at(offset_of!(FILE_FULL_DIR_INFO, EndOfFile)),
            u32_at(offset_of!(FILE_FULL_DIR_INFO, FileAttributes)),
            u32_at(offset_of!(FILE_FULL_DIR_INFO, FileNameLength)),
            u32_at(offset_of!(FILE_FULL_DIR_INFO, EaSize)),
        ) else {
            return Err(OpError::NotSupported);
        };
        let (name_start, tag, number) = if is_numbered {
            (
                offset_of!(FILE_ID_EXTD_DIR_INFO, FileName),
                u32_at(offset_of!(FILE_ID_EXTD_DIR_INFO, ReparsePointTag)),
                read(entry, offset_of!(FILE_ID_EXTD_DIR_INFO, FileId)),
            )
        } else {
            // Windows reuses the field for the tag.
            (offset_of!(FILE_FULL_DIR_INFO, FileName), Some(ea), None)
        };
        let name = entry
            .get(name_start..)
            .and_then(|tail| tail.get(..name_len as usize));
        // Unlike a list to look at, this must not pass over anything.
        let (Some(name), Some(tag)) = (name, tag) else {
            return Err(OpError::NotSupported);
        };
        let units = name.as_chunks().0.iter();
        let name: Vec<u16> = units.map(|unit| u16::from_ne_bytes(*unit)).collect();
        let dot = u16::from(b'.');
        if name == [dot] {
            if let Layout::Numbered { own_id: Some(own) } = *layout
                && number.and_then(|number| file_id(own.volume, number)) != Some(own)
            {
                *layout = Layout::Numbered { own_id: None };
            }
        } else if name != [dot, dot] {
            let id = match (*layout, number) {
                (Layout::Numbered { own_id: Some(own) }, Some(number)) => {
                    file_id(own.volume, number)
                }
                _ => None,
            };
            let is_reparse_point = attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0;
            let tag = if is_reparse_point { tag } else { 0 };
            let facts = facts(id, attributes, tag, size, modified);
            if each(OsString::from_wide(&name), facts).is_break() {
                return Ok(ControlFlow::Break(()));
            }
        }
        rest = match next {
            0 => None,
            next => Some(entry.get(next as usize..).ok_or(OpError::NotSupported)?),
        };
    }
    Ok(ControlFlow::Continue(()))
}
