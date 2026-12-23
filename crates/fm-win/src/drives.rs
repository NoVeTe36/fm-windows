use fm_core::{DriveKind, EntryTable, RawEntry, TableFull};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows::Win32::System::WindowsProgramming::{
    DRIVE_CDROM, DRIVE_FIXED, DRIVE_REMOTE, DRIVE_REMOVABLE,
};
use windows::core::HSTRING;

/// The drives of this computer, as folders named `C: Windows`.
///
/// Network drives show only their letter: asking a dead server for a name can take a
/// minute, and would hold back the local drives.
pub(crate) fn drives() -> Result<EntryTable, TableFull> {
    // SAFETY: The function takes nothing and only returns a bit mask.
    let present = unsafe { GetLogicalDrives() };
    let mut table = EntryTable::default();
    for letter in (0..26_u8).filter(|bit| present & (1 << bit) != 0) {
        let letter = char::from(b'A' + letter);
        let root = HSTRING::from(format!(r"{letter}:\"));
        // SAFETY: `root` is a null-terminated string that outlives the call.
        let kind = match unsafe { GetDriveTypeW(&root) } {
            DRIVE_FIXED => DriveKind::Fixed,
            DRIVE_REMOVABLE => DriveKind::Removable,
            DRIVE_REMOTE => DriveKind::Network,
            DRIVE_CDROM => DriveKind::Optical,
            _ => DriveKind::Other,
        };
        let label = if kind == DriveKind::Network {
            Vec::new()
        } else {
            label(&root)
        };
        let mut name: Vec<u16> = format!("{letter}:").encode_utf16().collect();
        if !label.is_empty() {
            name.push(u16::from(b' '));
            name.extend(label);
        }
        table.push(RawEntry {
            name: &name,
            size: 0,
            modified: 0,
            attributes: FILE_ATTRIBUTE_DIRECTORY.0,
            reparse_tag: 0,
            drive: Some(kind),
        })?;
    }
    Ok(table)
}

/// The label a person gave the drive; empty without one, or without a disk in the drive.
fn label(root: &HSTRING) -> Vec<u16> {
    // The longest label is 32 characters; the documentation asks for room for 261.
    let mut label = [0; 261];
    // SAFETY: `root` is null-terminated and the buffer valid for the length passed on.
    let known =
        unsafe { GetVolumeInformationW(root, Some(&mut label), None, None, None, None) }.is_ok();
    let len = label.iter().position(|&unit| unit == 0).unwrap_or(0);
    if known {
        label[..len].to_vec()
    } else {
        Vec::new()
    }
}
