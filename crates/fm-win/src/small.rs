use std::path::Path;

use fm_engine::ops::{Facts, Kind, OpError};
use windows::Wdk::Storage::FileSystem::{
    FILE_EA_INFORMATION, FileEaInformation, NtQueryInformationFile,
};
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Storage::FileSystem::{
    CREATE_NEW, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_BASIC_INFO, FILE_DISPOSITION_FLAG_ON_CLOSE,
    FILE_DISPOSITION_INFO_EX, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_MODE, FILE_SHARE_READ, FileStreamInfo, GetFileInformationByHandleEx, ReadFile,
    WriteFile,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;

use crate::disk::{KEPT_ATTRIBUTES, SHARE_ALL};
use crate::file::{File, op_error, path_error};
use crate::list::{bytes, read};

/// Larger files are left to Windows, which says how far it is.
const LARGEST: u64 = 1024 * 1024;

/// Copies a file that has nothing but its content, times and simple attributes, or gives
/// nothing when this one has more.
///
/// Windows would open each of the two files several times, and for small files that takes
/// longer than all the rest. Here the source is open already and the copy stays open until
/// it has its real name.
pub(crate) fn copy(source: &File, facts: &Facts, temp: &Path) -> Result<Option<File>, OpError> {
    if !is_small_and_plain(source, facts) {
        return Ok(None);
    }
    let content = read_all(source, facts.size)?;
    let copy = create(temp, SHARE_ALL, FILE_ATTRIBUTE_NORMAL)?;
    fill(&copy, source, &content, temp)?;
    Ok(Some(copy))
}

/// Copies such a file right to its real name.
///
/// Renaming a new file makes Windows and its virus scanner look at it once more, and that
/// takes longer than all the rest. So the copy has its name at once, but from its first
/// moment until it is complete, Windows erases it when it is closed: when this fails, or
/// when the program ends in any way.
pub(crate) fn copy_in_place(from: &Path, to: &Path) -> Result<Option<Facts>, OpError> {
    let share = FILE_SHARE_READ | FILE_SHARE_DELETE;
    let source = File::open(from, FILE_GENERIC_READ.0, share)?;
    let facts = source.facts()?;
    if facts.kind != Kind::File || !is_small_and_plain(&source, &facts) {
        return Ok(None);
    }
    let content = read_all(&source, facts.size)?;
    let copy = create(to, share, FILE_FLAG_DELETE_ON_CLOSE)?;
    fill(&copy, &source, &content, to)?;
    let written = copy.facts()?;
    if written.size != facts.size {
        return Err(OpError::Changed);
    }
    let stays = copy.write(&FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_ON_CLOSE,
    });
    // Drives with a simple format, such as exFAT, cannot take the mark back.
    Ok(stays.is_ok().then_some(written))
}

fn is_small_and_plain(source: &File, facts: &Facts) -> bool {
    facts.size <= LARGEST && is_simple(facts.attributes) && has_only_content(source)
}

fn create(
    path: &Path,
    share: FILE_SHARE_MODE,
    flags: FILE_FLAGS_AND_ATTRIBUTES,
) -> Result<File, OpError> {
    // A link of that name is something that is there, even when it leads nowhere.
    let flags = flags | FILE_FLAG_OPEN_REPARSE_POINT;
    let access = GENERIC_WRITE.0 | DELETE.0 | FILE_READ_ATTRIBUTES.0;
    File::open_with(path, access, share, CREATE_NEW, flags)
}

/// Writes the content, the times and the attributes.
fn fill(copy: &File, source: &File, content: &[u8], path: &Path) -> Result<(), OpError> {
    write_all(copy, content, path)?;
    let info: FILE_BASIC_INFO = source.read().map_err(op_error)?;
    copy.write(&FILE_BASIC_INFO {
        CreationTime: info.CreationTime,
        LastWriteTime: info.LastWriteTime,
        FileAttributes: match info.FileAttributes & KEPT_ATTRIBUTES {
            // Zero would mean to leave them as they are.
            0 => FILE_ATTRIBUTE_NORMAL.0,
            attributes => attributes,
        },
        ..Default::default()
    })
    .map_err(|error| path_error(error, path))
}

/// Not compressed, encrypted, sparse, kept online or anything else that needs care.
fn is_simple(attributes: u32) -> bool {
    attributes & !(KEPT_ATTRIBUTES | FILE_ATTRIBUTE_NORMAL.0) == 0
}

/// Whether nothing is stored beside the content. No answer counts as no.
fn has_only_content(file: &File) -> bool {
    has_one_stream(file) && extended_attributes_len(file) == Some(0)
}

fn has_one_stream(file: &File) -> bool {
    // Room for the one stream that every file has. More do not have to fit.
    let mut buffer = [0_u64; 16];
    // SAFETY: The handle is open, and the pointer and size describe `buffer`, which is
    // aligned to 8 bytes as the entries need.
    let answer = unsafe {
        GetFileInformationByHandleEx(
            file.handle(),
            FileStreamInfo,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
        )
    };
    let buffer = bytes(&buffer);
    let name: Vec<u8> = "::$DATA"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    // The offset of the next stream, the length of the name, two sizes, and the name.
    answer.is_ok()
        && read(buffer, 0) == Some(0_u32.to_le_bytes())
        && read(buffer, 4) == Some((name.len() as u32).to_le_bytes())
        && buffer[24..].starts_with(&name)
}

/// Linux, for one, keeps owners and rights there.
fn extended_attributes_len(file: &File) -> Option<u32> {
    let mut status = IO_STATUS_BLOCK::default();
    let mut info = FILE_EA_INFORMATION::default();
    // SAFETY: The handle is open and not for overlapped use, so the call is over when it
    // returns. The pointers are valid, and the size and type belong to the class.
    let answer = unsafe {
        NtQueryInformationFile(
            file.handle(),
            &raw mut status,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
            FileEaInformation,
        )
    };
    answer.is_ok().then_some(info.EaSize)
}

fn read_all(file: &File, size: u64) -> Result<Vec<u8>, OpError> {
    let size = usize::try_from(size).map_err(|_| OpError::TooLarge)?;
    // One more, to notice content that should not be there.
    let mut content = vec![0; size + 1];
    let mut len = 0;
    while len <= size {
        let mut more = 0;
        // SAFETY: The handle is open, and `more` is valid during the call.
        unsafe {
            ReadFile(
                file.handle(),
                Some(&mut content[len..]),
                Some(&raw mut more),
                None,
            )
        }
        .map_err(op_error)?;
        if more == 0 {
            break;
        }
        len += more as usize;
    }
    if len != size {
        return Err(OpError::Changed);
    }
    content.truncate(size);
    Ok(content)
}

fn write_all(file: &File, content: &[u8], path: &Path) -> Result<(), OpError> {
    let mut rest = content;
    while !rest.is_empty() {
        let mut written = 0;
        // SAFETY: The handle is open, and `written` is valid during the call.
        unsafe { WriteFile(file.handle(), Some(rest), Some(&raw mut written), None) }
            .map_err(|error| path_error(error, path))?;
        if written == 0 {
            return Err(OpError::DiskFull);
        }
        rest = &rest[written as usize..];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use windows::Wdk::Storage::FileSystem::NtSetEaFile;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_ENCRYPTED,
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_SPARSE_FILE, FILE_GENERIC_WRITE,
    };

    use super::*;

    struct TempFolder(PathBuf);

    impl TempFolder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("fm-small-{name}-{}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempFolder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn open(path: &Path) -> File {
        File::open(path, FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0, SHARE_ALL).unwrap()
    }

    #[test]
    fn what_needs_care_is_left_to_windows() {
        for attributes in [
            FILE_ATTRIBUTE_NORMAL.0,
            FILE_ATTRIBUTE_ARCHIVE.0,
            FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_HIDDEN.0,
        ] {
            assert!(is_simple(attributes), "{attributes:x}");
        }
        for special in [
            FILE_ATTRIBUTE_COMPRESSED,
            FILE_ATTRIBUTE_ENCRYPTED,
            FILE_ATTRIBUTE_SPARSE_FILE,
            FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        ] {
            assert!(!is_simple(FILE_ATTRIBUTE_ARCHIVE.0 | special.0));
        }
    }

    #[test]
    fn only_plain_files_are_copied_here() {
        let folder = TempFolder::new("plain");
        let copied = |name: &str| {
            let source = open(&folder.0.join(name));
            let facts = source.facts().unwrap();
            let temp = folder.0.join(format!("{name}.copy"));
            super::copy(&source, &facts, &temp).unwrap().is_some()
        };
        for (name, len) in [("empty", 0), ("some", 9), ("largest", LARGEST as usize)] {
            let content: Vec<u8> = (0..len).map(|ix| ix as u8).collect();
            fs::write(folder.0.join(name), &content).unwrap();
            assert!(copied(name), "{name}");
            let copy = fs::read(folder.0.join(format!("{name}.copy"))).unwrap();
            assert!(copy == content, "{name}");
        }
        fs::write(folder.0.join("larger"), vec![0; LARGEST as usize + 1]).unwrap();
        fs::write(folder.0.join("marked"), "content").unwrap();
        fs::write(folder.0.join("marked:Zone.Identifier"), "x").unwrap();
        fs::write(folder.0.join("attributes"), "content").unwrap();
        set_extended_attribute(&open(&folder.0.join("attributes")));
        for name in ["larger", "marked", "attributes"] {
            assert!(!copied(name), "{name}");
            assert!(!folder.0.join(format!("{name}.copy")).exists());
        }
    }

    fn set_extended_attribute(file: &File) {
        // One entry without a next one: flags, the lengths of name and value, `FM`, null, `x`.
        let entry: [u8; 12] = [0, 0, 0, 0, 0, 2, 1, 0, b'F', b'M', 0, b'x'];
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: The handle is open, and the pointer and size describe `entry`.
        let answer = unsafe {
            NtSetEaFile(
                file.handle(),
                &raw mut status,
                entry.as_ptr().cast(),
                entry.len() as u32,
            )
        };
        answer.ok().unwrap();
    }
}
