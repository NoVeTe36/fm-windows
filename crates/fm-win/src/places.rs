use std::ffi::OsString;
use std::ops::ControlFlow;
use std::os::windows::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf, Prefix};

use fm_core::{DriveKind, Location};
use fm_engine::{IconKey, Place, PlaceGroup, PlaceSource, ui_thread};
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, PROPERTYKEY};
use windows::Win32::NetworkManagement::WNet::{
    NET_RESOURCE_SCOPE, NETRESOURCEW, RESOURCE_CONNECTED, RESOURCE_REMEMBERED, RESOURCETYPE_DISK,
    RESOURCEUSAGE_NONE, WNetCloseEnum, WNetEnumResourceW, WNetOpenEnumW,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
    RegGetValueW, RegOpenKeyExW,
};
use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_STREAM};
use windows::Win32::UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FFFP_EXACTMATCH, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads,
    FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos, IEnumShellItems, IKnownFolderManager,
    IShellItem, IShellItem2, KF_FLAG_DEFAULT, KNOWNFOLDER_DEFINITION, KnownFolderManager,
    SHCreateItemFromParsingName, SHGetKnownFolderPath, SIGDN, SIGDN_FILESYSPATH,
    SIGDN_NORMALDISPLAY,
};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR, Result as WinResult, w};

use crate::com::Apartment;
use crate::drives::drives;
use crate::list::no_dialogs;

/// The places Explorer shows at its side. Reads what Windows has stored about them and
/// changes nothing there.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsPlaces;

impl PlaceSource for WindowsPlaces {
    fn places(&self, group: PlaceGroup, early: &mut dyn FnMut(&[Place])) -> Vec<Place> {
        ui_thread::assert_not_here();
        no_dialogs();
        match group {
            PlaceGroup::Pinned => pinned_or_usual(early),
            PlaceGroup::Drives => all_drives(early),
            PlaceGroup::Network => shares(),
            PlaceGroup::Linux => linux(),
        }
    }
}

/// The folder that Explorer calls "Quick access".
const QUICK_ACCESS: PCWSTR = w!("shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}");

/// More pinned folders than anybody has, in case the list never ends.
const MOST_PINNED: usize = 100;

fn pinned_or_usual(early: &mut dyn FnMut(&[Place])) -> Vec<Place> {
    let Ok(_apartment) = Apartment::enter() else {
        return Vec::new();
    };
    // SAFETY: Creates an object of Windows itself, on a thread that has COM.
    let known: Option<IKnownFolderManager> =
        unsafe { CoCreateInstance(&KnownFolderManager, None, CLSCTX_INPROC_SERVER) }.ok();
    let mut places = pinned(known.as_ref(), early).unwrap_or_default();
    if places.is_empty() {
        places = usual(known.as_ref());
    }
    places
}

/// What the person pinned, in their order.
fn pinned(
    known: Option<&IKnownFolderManager>,
    early: &mut dyn FnMut(&[Place]),
) -> WinResult<Vec<Place>> {
    let mut is_pinned = PROPERTYKEY::default();
    // SAFETY: The name is null-terminated and the pointer valid.
    unsafe { PSGetPropertyKeyFromName(w!("System.Home.IsPinned"), &mut is_pinned) }?;
    // SAFETY: The name is null-terminated.
    let folder: IShellItem = unsafe { SHCreateItemFromParsingName(QUICK_ACCESS, None) }?;
    // SAFETY: Asks an object of Windows for its entries.
    let items: IEnumShellItems = unsafe { folder.BindToHandler(None, &BHID_EnumItems) }?;
    let mut places = Vec::new();
    while places.len() < MOST_PINNED {
        let mut next = [None];
        // SAFETY: There is room for one object.
        let answer = unsafe { items.Next(&mut next, None) };
        let (true, [Some(item)]) = (answer.is_ok(), next) else {
            break;
        };
        // Files used lately are listed too. Asking one about itself could wake up a server, or
        // code that is not from Windows.
        if !is_plain_folder(&item) {
            continue;
        }
        let item: IShellItem2 = item.cast()?;
        // SAFETY: The key is valid during the call.
        let is_pinned = unsafe { item.GetBool(&is_pinned) }.is_ok_and(|pinned| pinned.as_bool());
        if is_pinned && let Some(place) = place_of(&item, known) {
            places.push(place);
            early(&places);
        }
    }
    Ok(places)
}

fn is_plain_folder(item: &IShellItem) -> bool {
    // SAFETY: Takes no pointers.
    let about = unsafe { item.GetAttributes(SFGAO_FOLDER | SFGAO_STREAM) };
    // An archive is both: Explorer opens it like a folder, but a list cannot.
    about.is_ok_and(|about| about == SFGAO_FOLDER)
}

fn place_of(item: &IShellItem, known: Option<&IKnownFolderManager>) -> Option<Place> {
    let path = shell_name(item, SIGDN_FILESYSPATH)?;
    let name = shell_name(item, SIGDN_NORMALDISPLAY)?;
    folder(name.to_string_lossy().into_owned(), path, known)
}

fn shell_name(item: &IShellItem, form: SIGDN) -> Option<OsString> {
    // SAFETY: Takes no pointers, and what it gives belongs to the caller.
    let name = Text(unsafe { item.GetDisplayName(form) }.ok()?);
    name.read()
}

fn folder(name: String, path: OsString, known: Option<&IKnownFolderManager>) -> Option<Place> {
    let at = Location::parse(&path).ok()?;
    let icon = known.and_then(|known| own_icon(at.path()?, known));
    Some(Place {
        name,
        icon: icon.unwrap_or(match &at {
            Location::Folder(path) if path.parent().is_none() && is_on_server(path) => {
                IconKey::Drive(DriveKind::Network)
            }
            _ => IconKey::Folder,
        }),
        at,
    })
}

fn is_on_server(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(prefix))
        if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
}

/// The usual folders, when nothing is pinned or nobody can tell.
fn usual(known: Option<&IKnownFolderManager>) -> Vec<Place> {
    let ids = [
        FOLDERID_Desktop,
        FOLDERID_Downloads,
        FOLDERID_Documents,
        FOLDERID_Pictures,
        FOLDERID_Music,
        FOLDERID_Videos,
    ];
    let place = |id| {
        // SAFETY: The id is valid during the call, and the text belongs to the caller.
        let path =
            Text(unsafe { SHGetKnownFolderPath(&raw const id, KF_FLAG_DEFAULT, None) }.ok()?);
        let path = path.read()?;
        let name = Path::new(&path).file_name()?.to_string_lossy().into_owned();
        folder(name, path, known)
    };
    ids.into_iter().filter_map(place).collect()
}

/// The icon of a folder that Windows gives one of its own, like the one for downloads.
///
/// This does not ask the folder itself, so no program can have its say.
fn own_icon(path: &Path, known: &IKnownFolderManager) -> Option<IconKey> {
    if is_on_server(path) {
        return None;
    }
    let path = HSTRING::from(path.as_os_str());
    // SAFETY: The path is null-terminated.
    let folder = unsafe { known.FindFolderFromPath(&path, FFFP_EXACTMATCH) }.ok()?;
    let mut about = KNOWNFOLDER_DEFINITION::default();
    // SAFETY: The pointer is valid during the call.
    unsafe { folder.GetFolderDefinition(&mut about) }.ok()?;
    // All of them belong to the caller now, and `Text` gives them back.
    let icon = Text(about.pszIcon);
    let _others = [
        about.pszName,
        about.pszDescription,
        about.pszRelativePath,
        about.pszParsingName,
        about.pszTooltip,
        about.pszLocalizedName,
        about.pszSecurity,
    ]
    .map(Text);
    resource(&icon.read()?.into_string().ok()?)
}

/// Reads something like `%SystemRoot%\system32\imageres.dll,-184`.
fn resource(text: &str) -> Option<IconKey> {
    let (file, index) = text.rsplit_once(',')?;
    let index = index.trim().parse().ok()?;
    let file = PathBuf::from(expand(file.trim().trim_matches('"'))?);
    file.is_absolute()
        .then_some(IconKey::Resource { file, index })
}

/// Puts the values of variables like `%SystemRoot%` into a text.
pub(crate) fn expand(text: &str) -> Option<OsString> {
    let text = HSTRING::from(text);
    let mut buffer = vec![0; 1024];
    // SAFETY: The text is null-terminated, and Windows writes no further than the buffer.
    let len = unsafe { ExpandEnvironmentStringsW(&text, Some(&mut buffer)) } as usize;
    // The length counts the null. It is larger than the buffer when that was too small.
    let len = len.checked_sub(1)?;
    (len < buffer.len()).then(|| OsString::from_wide(&buffer[..len]))
}

/// A text that Windows made, given back when dropped.
struct Text(PWSTR);

impl Text {
    fn read(&self) -> Option<OsString> {
        if self.0.is_null() {
            return None;
        }
        // SAFETY: Not null, and Windows ends its texts with a null.
        Some(OsString::from_wide(unsafe { self.0.as_wide() }))
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        // SAFETY: The text is ours, and nothing is a valid argument too.
        unsafe { CoTaskMemFree(Some(self.0.as_ptr().cast())) };
    }
}

fn all_drives(early: &mut dyn FnMut(&[Place])) -> Vec<Place> {
    let mut places = Vec::new();
    let com = Apartment::enter().ok();
    // Fails only for more drives than there are letters.
    let _ = drives(&mut |table| {
        places.extend(table.iter().map(|drive| Place {
            name: match drive.drive() {
                // Not a network drive: the name of its server could take a minute.
                Some(DriveKind::Fixed | DriveKind::Removable) if com.is_some() => {
                    named_by_windows(&drive.display_name())
                }
                _ => drive_name(&drive.display_name()),
            },
            at: Location::Drives.child(drive.name()),
            icon: IconKey::Drive(drive.drive().unwrap_or(DriveKind::Other)),
        }));
        places.sort_by(|a, b| a.at.path().cmp(&b.at.path()));
        early(&places);
        ControlFlow::Continue(())
    });
    places
}

/// The name of a drive on this computer. One without a label has one in the words of Windows,
/// such as `Local Disk (C:)`.
fn named_by_windows(name: &str) -> String {
    if name.contains(' ') {
        return drive_name(name);
    }
    let root = HSTRING::from(format!(r"{name}\"));
    // SAFETY: The path is null-terminated, and the caller has COM.
    let item: WinResult<IShellItem> = unsafe { SHCreateItemFromParsingName(&root, None) };
    let given = item
        .ok()
        .and_then(|item| shell_name(&item, SIGDN_NORMALDISPLAY));
    given.map_or_else(
        || name.to_owned(),
        |given| given.to_string_lossy().into_owned(),
    )
}

/// Turns `D: Data` around into `Data (D:)`, the way Explorer writes it.
fn drive_name(name: &str) -> String {
    match name.split_once(' ') {
        Some((letter, label)) => format!("{label} ({letter})"),
        None => name.to_owned(),
    }
}

/// Shared folders without a letter. Those that have one are among the drives.
fn shares() -> Vec<Place> {
    let mut found = Vec::new();
    for scope in [RESOURCE_CONNECTED, RESOURCE_REMEMBERED] {
        read_shares(scope, &mut found);
    }
    let mut places: Vec<Place> = Vec::new();
    for path in found {
        let Ok(at) = Location::parse(&path) else {
            continue;
        };
        let name = share_name(&at);
        // Windows does not care about capital letters there.
        let is_known = |place: &Place| place.name.to_lowercase() == name.to_lowercase();
        if !places.iter().any(is_known) {
            places.push(Place {
                name,
                at,
                icon: IconKey::Drive(DriveKind::Network),
            });
        }
    }
    places.sort_by_key(|place| place.name.to_lowercase());
    places
}

/// `docs (\\nas)`, as Explorer writes it.
fn share_name(at: &Location) -> String {
    let Some(path) = at.path() else {
        return String::new();
    };
    let root = path.display().to_string();
    let parts: Vec<&str> = root.trim_matches('\\').split('\\').collect();
    match parts.as_slice() {
        [server, .., share] => format!(r"{share} (\\{server})"),
        _ => root,
    }
}

/// Asks what this computer knows already. Neither scope sends anything over the network.
fn read_shares(scope: NET_RESOURCE_SCOPE, found: &mut Vec<OsString>) {
    /// Windows wants 16 KB, aligned for the pointers in it.
    const ROOM: usize = 16 * 1024 / size_of::<u64>();

    let mut list = HANDLE::default();
    // SAFETY: The pointer to the handle is valid during the call.
    let answer = unsafe {
        WNetOpenEnumW(
            scope,
            RESOURCETYPE_DISK,
            RESOURCEUSAGE_NONE,
            None,
            &mut list,
        )
    };
    if answer != ERROR_SUCCESS {
        return;
    }
    let mut buffer = vec![0_u64; ROOM];
    loop {
        let mut count = u32::MAX;
        let mut bytes = size_of_val(buffer.as_slice()) as u32;
        // SAFETY: The buffer has as many bytes as `bytes` says.
        let answer =
            unsafe { WNetEnumResourceW(list, &mut count, buffer.as_mut_ptr().cast(), &mut bytes) };
        // Also at the end, and when one entry does not fit, which no name can cause.
        if answer != ERROR_SUCCESS {
            break;
        }
        // SAFETY: Windows wrote `count` of these at the start of the buffer, which is aligned
        // for them. The texts they point to are in it as well.
        let entries = unsafe {
            std::slice::from_raw_parts(buffer.as_ptr().cast::<NETRESOURCEW>(), count as usize)
        };
        for entry in entries {
            if entry.lpLocalName.is_null() && !entry.lpRemoteName.is_null() {
                // SAFETY: Not null, and it ends with a null.
                found.push(OsString::from_wide(unsafe { entry.lpRemoteName.as_wide() }));
            }
        }
    }
    // SAFETY: Opened above, and nothing uses it any more.
    let _ = unsafe { WNetCloseEnum(list) };
}

/// Where the Windows Subsystem for Linux keeps what is installed, below the person's own keys.
const LINUX: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";

/// A system that is installed, and not one that is still being installed or removed.
const INSTALLED: u32 = 1;

/// Reads names from the registry, which starts no Linux.
fn linux() -> Vec<Place> {
    let mut places: Vec<_> = subkeys(LINUX)
        .into_iter()
        .filter_map(|id| {
            let key = HSTRING::from(format!(r"{LINUX}\{id}"));
            (read_number(&key, w!("State"))? == INSTALLED).then_some(())?;
            linux_place(read_text(&key, w!("DistributionName"))?)
        })
        .collect();
    places.sort_by_key(|place| place.name.to_lowercase());
    places
}

fn linux_place(name: String) -> Option<Place> {
    let at = Location::parse(format!(r"\\wsl.localhost\{name}\").as_ref()).ok()?;
    let file = PathBuf::from(expand(r"%SystemRoot%\System32\wsl.exe")?);
    Some(Place {
        name,
        at,
        icon: IconKey::Resource { file, index: 0 },
    })
}

/// An open key, closed when dropped.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: The key was opened by `subkeys` and nothing else closes it.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn subkeys(path: &str) -> Vec<String> {
    let mut key = HKEY::default();
    let path = HSTRING::from(path);
    // SAFETY: The path is null-terminated and the pointer valid.
    let answer = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &path, None, KEY_READ, &mut key) };
    if answer != ERROR_SUCCESS {
        return Vec::new();
    }
    let key = Key(key);
    let name = |ix| {
        // No key has a longer name.
        let mut name = [0; 256];
        let mut len = name.len() as u32;
        let to = PWSTR(name.as_mut_ptr());
        // SAFETY: `len` says how many units there is room for.
        let answer =
            unsafe { RegEnumKeyExW(key.0, ix, Some(to), &mut len, None, None, None, None) };
        (answer == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&name[..len as usize]))
    };
    (0..).map_while(name).collect()
}

fn read_number(key: &HSTRING, name: PCWSTR) -> Option<u32> {
    let mut number = 0_u32;
    let mut len = size_of::<u32>() as u32;
    // SAFETY: Both names are null-terminated, and `len` is the size of `number`.
    let answer = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut number).cast()),
            Some(&mut len),
        )
    };
    (answer == ERROR_SUCCESS).then_some(number)
}

fn read_text(key: &HSTRING, name: PCWSTR) -> Option<String> {
    let mut text = [0_u16; 512];
    let mut len = size_of_val(&text) as u32;
    // SAFETY: Both names are null-terminated, and `len` is the size of `text`.
    let answer = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    let text = text.split(|&unit| unit == 0).next()?;
    (answer == ERROR_SUCCESS && !text.is_empty()).then(|| String::from_utf16_lossy(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_written_as_explorer_does() {
        assert_eq!(drive_name("D: Dữ liệu cũ"), "Dữ liệu cũ (D:)");
        assert_eq!(drive_name("Z:"), "Z:");
        assert_eq!(named_by_windows("D: Dữ liệu"), "Dữ liệu (D:)");
        let share = |path: &str| share_name(&Location::parse(path.as_ref()).unwrap());
        assert_eq!(share(r"\\nas\Tài liệu"), r"Tài liệu (\\nas)");
        assert_eq!(share(r"\\nas\docs\2026"), r"2026 (\\nas)");
    }

    #[test]
    fn linux_is_found_below_its_own_server() {
        let place = linux_place("Ubuntu-24.04".to_owned()).unwrap();
        let path = Path::new(r"\\wsl.localhost\Ubuntu-24.04\");
        assert_eq!(place.at.path().map(Path::as_os_str), Some(path.as_os_str()));
        assert!(matches!(place.icon, IconKey::Resource { file, index: 0 } if file.is_absolute()));
    }

    #[test]
    fn icons_of_windows_are_read_from_their_description() {
        let Some(IconKey::Resource { file, index }) =
            resource(r"%SystemRoot%\system32\imageres.dll,-184")
        else {
            panic!("not read");
        };
        assert_eq!(index, -184);
        assert!(file.is_absolute() && file.ends_with(r"system32\imageres.dll"));
        for odd in ["", "imageres.dll", "imageres.dll,-1", r"C:\a.dll,b"] {
            assert_eq!(resource(odd), None, "{odd}");
        }
    }

    #[test]
    fn what_the_registry_lacks_is_nothing() {
        assert_eq!(subkeys(r"Software\fm-windows\no such key"), [""; 0]);
        let key = HSTRING::from(r"Software\fm-windows\no such key");
        assert_eq!(read_number(&key, w!("State")), None);
        assert_eq!(read_text(&key, w!("Name")), None);
    }
}
