use std::ops::ControlFlow;

use fm_core::{DriveKind, EntryTable, RawEntry, TableFull};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    BusTypeAta, BusTypeMmc, BusTypeNvme, BusTypeRAID, BusTypeSas, BusTypeSata, BusTypeScsi,
    BusTypeSpaces, BusTypeUfs, BusTypeUsb, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, GetLogicalDrives,
    GetVolumeInformationW, OPEN_EXISTING, STORAGE_BUS_TYPE,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY,
};
use windows::Win32::System::WindowsProgramming::{
    DRIVE_CDROM, DRIVE_FIXED, DRIVE_REMOTE, DRIVE_REMOVABLE,
};
use windows::core::HSTRING;

/// Hands over the drives of this computer, as folders named `C: Windows`.
///
/// Each drive is a batch of its own, and those that may need to spin up come last.
///
/// Network drives show only their letter: asking a dead server for a name can take a
/// minute, and would hold back the local drives.
pub(crate) fn drives(
    batch: &mut dyn FnMut(EntryTable) -> ControlFlow<()>,
) -> Result<(), TableFull> {
    for (letter, kind) in quick_first(present().map(|letter| (letter, kind(letter))).collect()) {
        let label = if kind == DriveKind::Network {
            Vec::new()
        } else {
            label(&root(letter))
        };
        let mut name: Vec<u16> = format!("{letter}:").encode_utf16().collect();
        if !label.is_empty() {
            name.push(u16::from(b' '));
            name.extend(label);
        }
        let mut table = EntryTable::default();
        table.push(RawEntry {
            name: &name,
            size: 0,
            modified: 0,
            attributes: FILE_ATTRIBUTE_DIRECTORY.0,
            reparse_tag: 0,
            drive: Some(kind),
        })?;
        if batch(table).is_break() {
            break;
        }
    }
    Ok(())
}

/// The drives there are, one bit per letter.
pub(crate) fn mask() -> u32 {
    // SAFETY: The function takes nothing and only returns a bit mask.
    unsafe { GetLogicalDrives() }
}

/// Whether a folder on the drive can stay open: nobody is going to unplug the drive.
pub(crate) fn can_stay_open(letter: char) -> bool {
    let kind = kind(letter);
    // Only local drives have a bus, and only those that call themselves fixed need asking.
    let bus = if kind == DriveKind::Fixed {
        bus(letter)
    } else {
        None
    };
    stays_plugged_in(kind, bus)
}

pub(crate) fn is_network_drive(letter: char) -> bool {
    kind(letter) == DriveKind::Network
}

/// Whether the drive is connected to this computer itself. One that some program makes up has no
/// connection to tell of, and may well be a server.
pub(crate) fn is_near(letter: char) -> bool {
    matches!(kind(letter), DriveKind::Fixed | DriveKind::Removable) && bus(letter).is_some()
}

/// Whether the drive is built in, so that reading files there for looks is quick.
pub(crate) fn is_built_in(letter: char) -> bool {
    kind(letter) == DriveKind::Fixed && bus(letter).is_some_and(is_inside)
}

/// Whether what is connected this way is a disk in the computer. A drive that some program
/// makes up calls itself fixed too, but has no such connection, and reading there can mean a
/// download.
fn is_inside(bus: STORAGE_BUS_TYPE) -> bool {
    [
        BusTypeAta,
        BusTypeSata,
        BusTypeNvme,
        BusTypeRAID,
        BusTypeSas,
        BusTypeScsi,
        BusTypeSpaces,
        BusTypeMmc,
        BusTypeUfs,
    ]
    .contains(&bus)
}

fn stays_plugged_in(kind: DriveKind, bus: Option<STORAGE_BUS_TYPE>) -> bool {
    match kind {
        DriveKind::Removable | DriveKind::Optical => false,
        // Large USB disks call themselves fixed.
        _ => bus != Some(BusTypeUsb),
    }
}

fn present() -> impl Iterator<Item = char> {
    let present = mask();
    (0..26_u8)
        .filter(move |bit| present & (1 << bit) != 0)
        .map(|bit| char::from(b'A' + bit))
}

fn root(letter: char) -> HSTRING {
    HSTRING::from(format!(r"{letter}:\"))
}

fn kind(letter: char) -> DriveKind {
    // SAFETY: The path is a null-terminated string that outlives the call.
    match unsafe { GetDriveTypeW(&root(letter)) } {
        DRIVE_FIXED => DriveKind::Fixed,
        DRIVE_REMOVABLE => DriveKind::Removable,
        DRIVE_REMOTE => DriveKind::Network,
        DRIVE_CDROM => DriveKind::Optical,
        _ => DriveKind::Other,
    }
}

/// Moves drives that may have to start turning, or have no disk, behind the others.
fn quick_first(mut drives: Vec<(char, DriveKind)>) -> Vec<(char, DriveKind)> {
    drives.sort_by_key(|&(_, kind)| match kind {
        DriveKind::Fixed => 0,
        DriveKind::Network | DriveKind::Other => 1,
        DriveKind::Removable => 2,
        DriveKind::Optical => 3,
    });
    drives
}

/// How the drive is connected, or nothing when it does not say.
fn bus(letter: char) -> Option<STORAGE_BUS_TYPE> {
    let device = HSTRING::from(format!(r"\\.\{letter}:"));
    // SAFETY: The path is null-terminated and outlives the call.
    let handle = unsafe {
        CreateFileW(
            &device,
            // No access at all: enough to ask, and needs no administrator.
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .ok()?;
    let answer = query_bus(handle);
    // SAFETY: The handle was opened above and nothing else closes it.
    let _ = unsafe { CloseHandle(handle) };
    answer
}

pub(crate) fn query_bus(device: HANDLE) -> Option<STORAGE_BUS_TYPE> {
    // The default asks for the description of the device.
    let query = STORAGE_PROPERTY_QUERY::default();
    let mut answer = STORAGE_DEVICE_DESCRIPTOR::default();
    let mut len = 0;
    // SAFETY: The handle is open, and the pointers and sizes describe `query` and `answer`.
    // Windows cuts off what does not fit.
    unsafe {
        DeviceIoControl(
            device,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of_val(&query) as u32,
            Some((&raw mut answer).cast()),
            size_of_val(&answer) as u32,
            Some(&mut len),
            None,
        )
    }
    .ok()?;
    (len as usize >= std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, RawPropertiesLength))
        .then_some(answer.BusType)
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

#[cfg(test)]
mod tests {
    use windows::Win32::Storage::FileSystem::{BusTypeUnknown, BusTypeVirtual};
    use windows::Win32::System::Ioctl::{PropertyStandardQuery, StorageDeviceProperty};

    use super::*;

    #[test]
    fn drives_that_can_be_slow_come_last() {
        use DriveKind::{Fixed, Network, Optical, Removable};
        let drives = vec![
            ('A', Removable),
            ('C', Fixed),
            ('D', Optical),
            ('E', Fixed),
            ('Z', Network),
        ];
        let letters: String = quick_first(drives).iter().map(|drive| drive.0).collect();
        assert_eq!(letters, "CEZAD");
    }

    #[test]
    fn nothing_stays_open_on_what_can_be_unplugged() {
        assert!(!stays_plugged_in(DriveKind::Removable, None));
        assert!(!stays_plugged_in(DriveKind::Optical, None));
        assert!(!stays_plugged_in(DriveKind::Fixed, Some(BusTypeUsb)));
        assert!(stays_plugged_in(DriveKind::Fixed, Some(BusTypeNvme)));
        assert!(stays_plugged_in(DriveKind::Fixed, None));
        assert!(stays_plugged_in(DriveKind::Network, None));
    }

    #[test]
    fn files_are_read_for_icons_only_from_disks_in_the_computer() {
        assert!(is_inside(BusTypeNvme));
        for bus in [BusTypeUsb, BusTypeVirtual, BusTypeUnknown] {
            assert!(!is_inside(bus), "{bus:?}");
        }
        // No drive has this letter, so nothing answers.
        assert!(!is_built_in('?'));
    }

    #[test]
    fn the_question_for_the_bus_is_the_default() {
        let query = STORAGE_PROPERTY_QUERY::default();
        assert_eq!(query.PropertyId, StorageDeviceProperty);
        assert_eq!(query.QueryType, PropertyStandardQuery);
    }
}
