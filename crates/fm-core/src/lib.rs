//! What a folder listing is, and how a person moves between folders.
//!
//! Nothing here touches the disk, so all of it can be tested without one.

#![forbid(unsafe_code)]

mod entries;
mod filter;
mod history;
mod location;
mod new_name;
mod order;
mod selection;

pub use entries::{DriveKind, Entry, EntryTable, RawEntry, TableFull};
pub use filter::Filter;
pub use history::{History, Place};
pub use location::{Location, LocationError, child_path};
pub use new_name::{NameError, check_new_name, numbered};
pub use order::{Collation, Sort, SortBy, Visible, sorted, visible};
pub use selection::{Pick, Selection};
