//! The icons of the machine that runs the tests.

use std::fs;
use std::path::PathBuf;

use fm_core::DriveKind;
use fm_engine::{IconKey, IconPixels, IconSource};
use fm_win::ShellIcons;
use windows::Win32::System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources};

fn own(path: PathBuf) -> IconKey {
    IconKey::Own {
        path,
        modified: 0,
        size: 0,
    }
}

fn kind(extension: &str) -> IconKey {
    IconKey::Kind(extension.encode_utf16().collect())
}

fn assert_visible(icon: &IconPixels, size: u32, what: &IconKey) {
    assert_eq!(icon.size, size);
    assert_eq!(icon.bgra.len(), (size * size * 4) as usize);
    let solid = icon.bgra.as_chunks::<4>().0.iter();
    let solid = solid.filter(|pixel| pixel[3] > 128).count();
    assert!(solid > (size * size / 10) as usize, "{what:?}: {solid}");
}

#[test]
fn every_kind_has_an_icon_in_every_size() {
    let mut keys = vec![IconKey::Folder];
    keys.extend(["txt", "exe", "lnk", "jpg", "zip", "", "no-such-kind"].map(kind));
    keys.extend(
        [
            DriveKind::Fixed,
            DriveKind::Removable,
            DriveKind::Network,
            DriveKind::Optical,
            DriveKind::Other,
        ]
        .map(IconKey::Drive),
    );
    for key in &keys {
        for size in [16, 20, 24, 32, 48] {
            let icon = ShellIcons.icon(key, size);
            assert_visible(&icon.unwrap_or_else(|| panic!("{key:?} {size}")), size, key);
        }
    }
    let differ = ShellIcons.icon(&IconKey::Folder, 16) != ShellIcons.icon(&kind("txt"), 16);
    assert!(differ, "a folder looks like a text file");
}

#[test]
fn programs_show_their_own_icon() {
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let key = own(system.join("explorer.exe"));
    assert_visible(&ShellIcons.icon(&key, 32).unwrap(), 32, &key);
}

#[test]
fn files_without_an_icon_give_none() {
    let folder = std::env::temp_dir().join(format!("fm-icons-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("empty.exe"), b"").unwrap();
    fs::write(
        folder.join("broken.exe"),
        [b'M', b'Z', 0xFF, 0xFF].repeat(300),
    )
    .unwrap();
    fs::write(
        folder.join("broken.ico"),
        [0, 0, 1, 0, 0xFF, 0xFF, 9, 9].repeat(9),
    )
    .unwrap();
    let icons: Vec<_> = ["empty.exe", "broken.exe", "broken.ico", "missing.exe"]
        .iter()
        .map(|name| ShellIcons.icon(&own(folder.join(name)), 16))
        .collect();
    // Nothing keeps the files.
    fs::remove_dir_all(&folder).unwrap();
    assert_eq!(icons, [None, None, None, None]);

    let long = PathBuf::from(format!(r"C:\{}.exe", "x".repeat(300)));
    assert_eq!(ShellIcons.icon(&own(long), 16), None);
    let share = PathBuf::from(r"\\server\share\x.exe");
    assert_eq!(ShellIcons.icon(&own(share), 16), None);
}

#[test]
fn icons_leave_nothing_behind() {
    let objects = || {
        // SAFETY: The handle stands for this process and needs no closing.
        unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) }
    };
    let keys = [kind("txt"), kind("jpg"), IconKey::Folder];
    let load = |times| {
        for ix in 0..times {
            ShellIcons.icon(&keys[ix % keys.len()], 20).unwrap();
        }
    };
    load(30);
    let before = objects();
    load(2000);
    let after = objects();
    // Other tests run at the same time and hold a few.
    assert!(after < before + 50, "{before} then {after}");
}
