//! What a folder listing is, and how a person moves between folders.
//!
//! Nothing here touches the disk, so all of it can be tested without one.

#![forbid(unsafe_code)]

mod archive;
mod entries;
mod filter;
mod found;
mod history;
mod location;
mod movie_kind;
mod new_name;
mod order;
mod picture_kind;
mod selection;
mod text_file;

pub use archive::{is_archive, unpacked_name};
pub use entries::{DriveKind, Entry, EntryTable, RawEntry, TableFull};
pub use filter::Filter;
pub use found::{Found, without_nested};
pub use history::{History, Place};
pub use location::{Location, LocationError, child_path};
pub use movie_kind::{MovieKind, movie_kind};
pub use new_name::{NameError, check_new_name, numbered};
pub use order::{Collation, Sort, SortBy, Visible, sorted, sorted_found, visible};
pub use picture_kind::{PictureKind, is_pdf, picture_kind};
pub use selection::{Pick, Selection};
pub use text_file::{Encoding, TextFile, read_text};
