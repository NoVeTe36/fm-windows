//! What the window needs from the system, and the threads that wait for it.
//!
//! The traits here are the border between the application and Windows: `fm-win` implements
//! them with system calls, tests implement them with made-up data.

#![forbid(unsafe_code)]

mod lister;
mod source;
pub mod ui_thread;

pub use lister::{Event, Lister, Listing};
pub use source::{DateText, DirSource, ListError, OpenError, Opener};
