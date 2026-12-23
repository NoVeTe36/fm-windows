//! What a folder listing is, and how a person moves between folders.
//!
//! Nothing here touches the disk, so all of it can be tested without one.

#![forbid(unsafe_code)]

mod entries;
mod history;
mod location;

pub use entries::{Entry, EntryTable, RawEntry, TableFull};
pub use history::{History, Place};
pub use location::{Location, LocationError};
