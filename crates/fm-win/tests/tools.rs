//! Starting other programs, with a helper for what they add to Windows.
//!
//! This program is its own helper, so it has its own `main` in place of the usual one. Under
//! the names `sleep.exe` and `crash.exe` it is a helper with a broken extension in it.

#![expect(clippy::unwrap_used, reason = "a test may stop at the first surprise")]

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use fm_engine::{ArchiveKind, Tool, ToolError, Tools, UnpackTo};
use fm_win::{SHELL_TOOL, WindowsTools, run_shell_tool};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    PostMessageW, WM_CLOSE,
};
use windows::core::BOOL;

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some(SHELL_TOOL) {
        let program = std::env::current_exe().unwrap();
        return match program.file_stem().and_then(|name| name.to_str()) {
            Some("sleep") => loop {
                std::thread::sleep(Duration::from_secs(1));
            },
            Some("crash") => std::process::abort(),
            _ => run_shell_tool(),
        };
    }
    let tests: [(&str, fn()); 7] = [
        ("a_helper_that_hangs_is_ended", a_helper_that_hangs_is_ended),
        (
            "a_helper_that_breaks_down_is_only_an_error",
            a_helper_that_breaks_down,
        ),
        (
            "a_missing_file_has_no_properties",
            a_missing_file_has_no_properties,
        ),
        ("properties_show_and_the_helper_ends", properties_show),
        ("the_menu_of_windows_opens", the_menu_of_windows_opens),
        ("winrar_packs_and_unpacks", winrar_packs_and_unpacks),
        (
            "winrar_packs_more_than_a_command_line_holds",
            winrar_packs_more_than_a_command_line_holds,
        ),
    ];
    // As the usual one does with a name to filter by.
    let filter = std::env::args().skip(1).find(|arg| !arg.starts_with('-'));
    for (name, test) in tests {
        if filter
            .as_ref()
            .is_none_or(|filter| name.contains(&**filter))
        {
            let start = Instant::now();
            // A panic ends this program with an error, which is all that is needed.
            test();
            println!("test {name} ... ok, {:?}", start.elapsed());
        }
    }
    ExitCode::SUCCESS
}

struct TempFolder(PathBuf);

impl TempFolder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("fm-tools-{name}-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        Self(folder)
    }

    fn file(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, name).unwrap();
        path
    }

    /// This program under another name.
    fn helper(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
        path
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        // A program that ended a moment ago can still be held by Windows.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn a_helper_that_hangs_is_ended() {
    let folder = TempFolder::new("hangs");
    let helper = folder.helper("sleep.exe");
    let tools = WindowsTools::new(helper.clone()).with_patience(Duration::from_millis(500));
    let start = Instant::now();
    let result = tools.run(Tool::MoreOptions, &[folder.file("a.txt")]);
    assert_eq!(result, Err(ToolError::NotAnswering));
    assert!(start.elapsed() < Duration::from_secs(5));
    // Windows deletes no program that runs.
    fs::remove_file(helper).unwrap();
}

fn a_helper_that_breaks_down() {
    let folder = TempFolder::new("breaks");
    let tools = WindowsTools::new(folder.helper("crash.exe"));
    let result = tools.run(Tool::MoreOptions, &[folder.file("a.txt")]);
    assert_eq!(result, Err(ToolError::Broken));
}

fn a_missing_file_has_no_properties() {
    let folder = TempFolder::new("missing");
    let tools = WindowsTools::new(std::env::current_exe().unwrap());
    let result = tools.run(Tool::Properties, &[folder.0.join("none.txt")]);
    assert_eq!(result, Err(ToolError::NotFound));
}

/// Tests that put something on the screen, for a moment.
fn may_show() -> bool {
    let may = std::env::var_os("FM_TEST_DIALOGS").is_some();
    if !may {
        println!("skipped: FM_TEST_DIALOGS does not allow windows");
    }
    may
}

/// Runs the helper by hand, to know its process, and returns how long its answer took.
fn with_helper(tool: &str, items: &[PathBuf], then: impl FnOnce(u32)) -> Duration {
    use std::os::windows::ffi::OsStrExt;
    let start = Instant::now();
    let mut helper = Command::new(std::env::current_exe().unwrap())
        .args([SHELL_TOOL, tool])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let paths = items
        .iter()
        .flat_map(|item| item.as_os_str().encode_wide().chain([0]))
        .flat_map(u16::to_le_bytes);
    let mut input = helper.stdin.take().unwrap();
    input.write_all(&paths.collect::<Vec<_>>()).unwrap();
    drop(input);
    let mut answer = [1; 4];
    let mut output = helper.stdout.take().unwrap();
    output.read_exact(&mut answer).unwrap();
    let took = start.elapsed();
    assert_eq!(answer, [0; 4]);
    then(helper.id());
    let closed = Instant::now();
    let start = closed;
    while helper.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(15) {
            helper.kill().unwrap();
            panic!("the helper stays");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Whatever it was, it is closed, and the keyboard belongs to someone else.
    let stayed = closed.elapsed();
    assert!(stayed < Duration::from_secs(2), "stayed for {stayed:?}");
    took
}

/// The visible windows of a process, or of all: handle, class and title.
fn windows_of(process: Option<u32>) -> Vec<(HWND, String, String)> {
    unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the address of the vector below, which outlives the search.
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(window) };
        true.into()
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: `add` treats the number as the address of a vector, which it is.
    unsafe { EnumWindows(Some(add), LPARAM((&raw mut all) as isize)) }.unwrap();
    let mut found = Vec::new();
    for window in all {
        let (mut owner, mut class, mut title) = (0, [0; 100], [0; 300]);
        // SAFETY: All only ask, and the buffers are valid during the calls.
        let (is_visible, class_len, title_len) = unsafe {
            GetWindowThreadProcessId(window, Some(&raw mut owner));
            (
                IsWindowVisible(window).as_bool(),
                GetClassNameW(window, &mut class) as usize,
                GetWindowTextW(window, &mut title) as usize,
            )
        };
        if process.is_none_or(|process| owner == process) && is_visible {
            let text = |units: &[u16]| String::from_utf16_lossy(units);
            found.push((window, text(&class[..class_len]), text(&title[..title_len])));
        }
    }
    found
}

fn wait_for_window(process: u32, class: &str) -> (HWND, String) {
    let start = Instant::now();
    loop {
        let windows = windows_of(Some(process));
        if let Some((window, _, title)) = windows.iter().find(|(_, its, _)| its == class) {
            return (*window, title.clone());
        }
        assert!(start.elapsed() < Duration::from_secs(15), "{windows:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

const DIALOG: &str = "#32770";
const MENU: &str = "#32768";

fn properties_show() {
    if !may_show() {
        return;
    }
    let folder = TempFolder::new("properties");
    let one = folder.file("Ảnh cưới.txt");
    let two = folder.file("b.txt");
    let other = TempFolder::new("other");
    let far = other.file("b.txt");
    for items in [
        vec![one.clone()],
        vec![one.clone(), two],
        vec![one.clone(), far],
    ] {
        let took = with_helper("properties", &items, |process| {
            let (window, title) = wait_for_window(process, DIALOG);
            println!("properties: {title:?}");
            assert!(
                title.contains("Ảnh cưới") || title.contains("b.txt"),
                "{title}"
            );
            // Nobody closes it faster, and the helper has to see it once. Otherwise it waits
            // for half a minute, which does no harm.
            std::thread::sleep(Duration::from_millis(300));
            // SAFETY: Only sends a message.
            unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
        });
        println!("properties of {} answered after {took:?}", items.len());
    }

    // The same as the application does it.
    // Windows leaves the extension out of the title, unless it is set to show it.
    let name = format!("fm-tools-{}", std::process::id());
    let file = folder.file(&format!("{name}.txt"));
    let tools = WindowsTools::new(std::env::current_exe().unwrap());
    tools.run(Tool::Properties, &[file]).unwrap();
    let start = Instant::now();
    let window = loop {
        let mut windows = windows_of(None).into_iter();
        if let Some((window, ..)) = windows.find(|(_, _, title)| title.contains(&name)) {
            break window;
        }
        assert!(start.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(50));
    };
    // SAFETY: Only sends a message.
    unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
}

fn the_menu_of_windows_opens() {
    if !may_show() {
        return;
    }
    let folder = TempFolder::new("menu");
    let items = [folder.file("a.txt"), folder.file("b.txt")];
    let other = TempFolder::new("other");
    let far = [items[0].clone(), other.file("c.txt")];
    let here = std::slice::from_ref(&folder.0);
    for items in [&items[..1], &items[..], here, &far[..]] {
        let took = with_helper("menu", items, |process| {
            let (window, _) = wait_for_window(process, MENU);
            // SAFETY: Only sends a message, which ends the menu.
            unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
        });
        println!("menu for {} answered after {took:?}", items.len());
    }
}

fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn winrar_packs_and_unpacks() {
    let tools = WindowsTools::new(PathBuf::new());
    if !tools.can_archive() {
        println!("skipped: no WinRAR here");
        return;
    }
    if !may_show() {
        return;
    }
    let folder = TempFolder::new("winrar");
    // Names that a careless command line would take apart.
    let inside = folder.0.join("Ảnh cưới; 2 & 3");
    fs::create_dir(&inside).unwrap();
    let write = |name: &str| fs::write(inside.join(name), name).unwrap();
    write("-ibck.txt");
    write("@a.txt");
    let items = [inside.join("-ibck.txt"), inside.join("@a.txt")];
    for (kind, ending) in [(ArchiveKind::Rar, "rar"), (ArchiveKind::Zip, "zip")] {
        tools.run(Tool::Pack(kind), &items).unwrap();
        let archive = inside.join(format!("Ảnh cưới; 2 & 3.{ending}"));
        wait_for("the archive", || is_whole(&archive));
        tools
            .run(
                Tool::Unpack(UnpackTo::OwnFolder),
                std::slice::from_ref(&archive),
            )
            .unwrap();
        let unpacked = inside.join("Ảnh cưới; 2 & 3");
        for name in ["-ibck.txt", "@a.txt"] {
            wait_for("the files", || {
                fs::read_to_string(unpacked.join(name)).is_ok_and(|text| text == name)
            });
        }
        wait_for("the end of it", || fs::remove_dir_all(&unpacked).is_ok());

        // With one of them there, WinRAR would ask the person.
        for item in &items {
            fs::remove_file(item).unwrap();
        }
        tools
            .run(Tool::Unpack(UnpackTo::Here), std::slice::from_ref(&archive))
            .unwrap();
        wait_for("the files that were gone", || {
            items.iter().all(|item| is_whole(item))
        });
        wait_for("the archive to be free", || {
            fs::remove_file(&archive).is_ok()
        });
    }
}

fn winrar_packs_more_than_a_command_line_holds() {
    let tools = WindowsTools::new(PathBuf::new());
    if !tools.can_archive() || !may_show() {
        println!("skipped: no WinRAR here, or no windows allowed");
        return;
    }
    let folder = TempFolder::new("many");
    let inside = folder.0.join("nhiều file");
    fs::create_dir(&inside).unwrap();
    let items: Vec<_> = (0..1000)
        .map(|n| inside.join(format!("ảnh {n} {}.txt", "x".repeat(30))))
        .collect();
    for item in &items {
        fs::write(item, "x").unwrap();
    }
    tools.run(Tool::Pack(ArchiveKind::Zip), &items).unwrap();
    let archive = inside.join("nhiều file.zip");
    wait_for("the archive", || is_whole(&archive));
    tools
        .run(Tool::Unpack(UnpackTo::OwnFolder), &[archive])
        .unwrap();
    let unpacked = inside.join("nhiều file");
    wait_for("all files", || {
        fs::read_dir(&unpacked).is_ok_and(|files| files.count() == items.len())
    });
    wait_for("the end of it", || fs::remove_dir_all(&unpacked).is_ok());
}

/// Whether the file is there and nobody writes to it any more.
fn is_whole(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new().read(true).share_mode(0).open(path);
    file.is_ok_and(|file| file.metadata().is_ok_and(|data| data.len() > 0))
}
