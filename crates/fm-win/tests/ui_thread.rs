//! Alone in its file, because marking a thread lasts for the whole process.

use std::ops::ControlFlow;

use fm_core::Location;
use fm_engine::{DirSource, ui_thread};
use fm_win::WindowsSource;

#[test]
#[should_panic(expected = "would freeze the window")]
fn listing_on_the_ui_thread_is_caught() {
    ui_thread::mark();
    let _ = WindowsSource.list(&Location::Drives, &mut |_| ControlFlow::Continue(()));
}
