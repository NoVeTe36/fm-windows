//! Starts the real program and looks at the window it opens.
#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use std::path::Path;
use std::process::{Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::BOOL;

/// A running program, stopped when the test ends.
struct App(Child);

impl App {
    fn start(args: &[&Path]) -> Self {
        let exe = env!("CARGO_BIN_EXE_fm");
        Self(Command::new(exe).args(args).spawn().unwrap())
    }

    /// Waits for a visible window with a title; returns its class and title.
    fn window(&mut self) -> (String, String) {
        let start = Instant::now();
        loop {
            if let Some(found) = visible_window(self.0.id()) {
                return found;
            }
            assert_eq!(self.0.try_wait().unwrap(), None, "the program stopped");
            assert!(start.elapsed() < Duration::from_secs(30), "no window");
            sleep(Duration::from_millis(50));
        }
    }

    fn assert_runs_on(&mut self) {
        sleep(Duration::from_secs(3));
        assert_eq!(self.0.try_wait().unwrap(), None, "the program stopped");
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Search {
    process: u32,
    found: Option<(String, String)>,
}

fn visible_window(process: u32) -> Option<(String, String)> {
    unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the address of a `Search` that lives and is used by nobody
        // else until `EnumWindows` returns.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        let mut process = 0;
        let (mut class, mut title) = ([0; 256], [0; 256]);
        // SAFETY: The window comes from the system, and every buffer is live. A window that
        // is gone by now only makes these calls fail.
        let (is_visible, class_len, title_len) = unsafe {
            GetWindowThreadProcessId(window, Some(&mut process));
            (
                IsWindowVisible(window).as_bool(),
                GetClassNameW(window, &mut class),
                GetWindowTextW(window, &mut title),
            )
        };
        if process != search.process || !is_visible || title_len == 0 {
            return true.into();
        }
        let text = |buffer: &[u16], len: i32| String::from_utf16_lossy(&buffer[..len as usize]);
        search.found = Some((text(&class, class_len), text(&title, title_len)));
        false.into()
    }
    let mut search = Search {
        process,
        found: None,
    };
    // SAFETY: `look` matches the expected signature and gets the address of `search`, which
    // outlives the call. Stopping early counts as an error, which says nothing here.
    let _ = unsafe { EnumWindows(Some(look), LPARAM((&raw mut search) as isize)) };
    search.found
}

#[test]
fn the_window_is_named_after_its_folder() {
    let folder = std::env::temp_dir().join(format!("fm thử {}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), "a").unwrap();

    let mut app = App::start(&[&folder]);
    let (_, title) = app.window();
    app.assert_runs_on();
    drop(app);
    std::fs::remove_dir_all(&folder).unwrap();

    assert_eq!(title, folder.file_name().unwrap().to_str().unwrap());
}

#[test]
fn a_folder_that_does_not_exist_still_opens_a_window() {
    let mut app = App::start(&[Path::new(r"C:\fm there is no such folder")]);
    let (class, title) = app.window();
    assert_eq!(title, "fm there is no such folder");
    assert_ne!(class, "#32770", "a message box instead of the window");
    app.assert_runs_on();
}

/// The options for measuring must not reach a build that people use.
#[cfg(not(feature = "bench"))]
#[test]
fn unknown_arguments_are_explained_in_a_message_box() {
    let mut app = App::start(&[Path::new("--autoscroll"), Path::new("5")]);
    let (class, title) = app.window();
    assert_eq!((class.as_str(), title.as_str()), ("#32770", "fm"));
}
