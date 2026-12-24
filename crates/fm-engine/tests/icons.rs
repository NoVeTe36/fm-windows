#![expect(clippy::unwrap_used, reason = "a test may stop at the first surprise")]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fm_core::{DriveKind, EntryTable, Location, RawEntry};
use fm_engine::{IconKey, IconLoader, icon_key};
use fm_testkit::{FakeIcons, Gate, folder};

const LINK: u32 = 0x400;
const CLOUD_ONLY: u32 = 0x0040_0000;

fn key(at: &Location, name: &str, attributes: u32, drive: Option<DriveKind>) -> IconKey {
    let name: Vec<u16> = name.encode_utf16().collect();
    let mut table = EntryTable::default();
    table
        .push(RawEntry {
            name: &name,
            size: 0,
            modified: 0,
            attributes,
            reparse_tag: if attributes & LINK == 0 {
                0
            } else {
                0xA000_000C
            },
            drive,
        })
        .unwrap();
    icon_key(at, &table.get(0).unwrap())
}

fn kind(extension: &str) -> IconKey {
    IconKey::Kind(extension.encode_utf16().collect())
}

fn own(path: &str) -> IconKey {
    IconKey::Own {
        path: PathBuf::from(path),
        modified: 0,
        size: 0,
    }
}

fn next(loader: &IconLoader) -> IconKey {
    let start = std::time::Instant::now();
    loop {
        if let Ok((key, size, _)) = loader.loaded.try_recv() {
            loader.took(&key, size);
            return key;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "no icon");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn only_programs_and_icons_on_a_drive_show_their_own() {
    let here = folder(r"C:\a");
    assert_eq!(key(&here, "x.exe", 0, None), own(r"C:\a\x.exe"));
    assert_eq!(key(&here, "X.ICO", 0, None), own(r"C:\a\X.ICO"));

    assert_eq!(key(&here, "x.exe", CLOUD_ONLY, None), kind("exe"));
    assert_eq!(key(&here, "x.exe", LINK, None), kind("exe"));
    assert_eq!(key(&here, "x.lnk", 0, None), kind("lnk"));
    let share = folder(r"\\server\share\");
    assert_eq!(key(&share, "x.exe", 0, None), kind("exe"));
}

#[test]
fn files_of_a_kind_share_an_icon() {
    let here = folder(r"C:\a");
    assert_eq!(key(&here, "A.TXT", 0, None), kind("txt"));
    assert_eq!(key(&here, "b.txt", 0, None), kind("txt"));
    assert_eq!(key(&here, "README", 0, None), kind(""));
    let sentence = format!("Mr. {}", "x".repeat(40));
    assert_eq!(key(&here, &sentence, 0, None), kind(""));

    assert_eq!(key(&here, "folder.exe", 0x10, None), IconKey::Folder);
    let drive = Some(DriveKind::Optical);
    assert_eq!(
        key(&Location::Drives, "D:", 0x10, drive),
        IconKey::Drive(DriveKind::Optical)
    );
}

#[test]
fn a_program_that_changed_gets_another_icon() {
    let here = folder(r"C:\a");
    let program = |size, modified| {
        let name: Vec<u16> = "x.exe".encode_utf16().collect();
        let mut table = EntryTable::default();
        table
            .push(RawEntry {
                name: &name,
                size,
                modified,
                attributes: 0,
                reparse_tag: 0,
                drive: None,
            })
            .unwrap();
        icon_key(&here, &table.get(0).unwrap())
    };
    assert_eq!(program(1, 1), program(1, 1));
    assert_ne!(program(1, 1), program(2, 1));
    assert_ne!(program(1, 1), program(1, 2));
}

#[test]
fn an_own_icon_has_a_general_one() {
    let program = own(r"C:\a\X.EXE");
    assert_eq!(program.general(), Some(kind("exe")));
    assert_eq!(kind("exe").general(), None);
}

#[test]
fn a_slow_file_holds_up_no_other_kind_and_what_is_gone_is_not_loaded() {
    let gate = Gate::default();
    let source = Arc::new(FakeIcons::slow_files(&gate));
    let loader = IconLoader::new(source.clone());
    loader.want(1, vec![own(r"C:\1.exe"), own(r"C:\2.exe"), kind("txt")], 16);
    assert_eq!(next(&loader), kind("txt"));
    while source.asked().len() < 2 {
        std::thread::sleep(Duration::from_millis(1));
    }

    // Both lists scroll on while the first file is still being read.
    loader.want(1, vec![own(r"C:\3.exe")], 16);
    loader.want(2, vec![own(r"C:\3.exe")], 16);
    gate.allow(5);
    assert_eq!(next(&loader), own(r"C:\1.exe"));
    assert_eq!(next(&loader), own(r"C:\3.exe"));
    loader.want(1, Vec::new(), 16);
    loader.want(2, Vec::new(), 16);
    std::thread::sleep(Duration::from_millis(50));
    assert!(!source.asked().contains(&own(r"C:\2.exe")));
}

#[test]
fn nothing_is_loaded_twice() {
    let source = Arc::new(FakeIcons::default());
    let loader = IconLoader::new(source.clone());
    for _ in 0..100 {
        loader.want(1, vec![kind("txt")], 16);
        std::thread::sleep(Duration::from_micros(200));
    }
    assert_eq!(source.asked(), [kind("txt")]);
    // Another size is another icon.
    loader.want(1, vec![kind("txt")], 24);
    while source.asked().len() < 2 {
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn what_arrived_is_not_wanted_any_more() {
    let gate = Gate::default();
    let source = Arc::new(FakeIcons::slow_files(&gate));
    let loader = IconLoader::new(source.clone());
    let files: Vec<_> = (0..4).map(|ix| own(&format!(r"C:\{ix}.exe"))).collect();
    // The list is not drawn again before all have arrived.
    loader.want(1, files.clone(), 16);
    for file in &files {
        gate.allow(1);
        assert_eq!(next(&loader), *file);
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(source.asked(), files);
}
