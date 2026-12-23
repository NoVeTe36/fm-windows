//! Catches work that would freeze the window.

use std::sync::OnceLock;
use std::thread::{self, ThreadId};

static UI_THREAD: OnceLock<ThreadId> = OnceLock::new();

/// Remembers the current thread as the one that draws the window.
pub fn mark() {
    // Only the first call counts; a process has one such thread.
    let _ = UI_THREAD.set(thread::current().id());
}

/// Panics in debug builds when called on the marked thread.
///
/// Every function that waits for a disk, the network or another program calls this first.
#[track_caller]
pub fn assert_not_here() {
    debug_assert_ne!(
        UI_THREAD.get(),
        Some(&thread::current().id()),
        "this call can wait and would freeze the window"
    );
}
