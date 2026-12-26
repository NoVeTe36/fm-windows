//! What the window needs from the system, and the threads that wait for it.
//!
//! The traits here are the border between the application and Windows: `fm-win` implements
//! them with system calls, tests implement them with made-up data.

#![forbid(unsafe_code)]

mod alarm;
mod clipboard;
mod finder;
mod icons;
mod lister;
mod movie;
pub mod ops;
mod places;
mod player;
mod preview;
mod source;
mod stop;
mod tools;
pub mod ui_thread;
mod volume;
mod watcher;

pub use clipboard::{Clip, ClipError, FileClipboard, Intent};
pub use finder::{FindEvent, FindSummary, Finder, Finding, MOST_FOUND, Search};
pub use icons::{IconKey, IconLoader, IconPixels, IconSource, LoadedIcon, icon_key};
pub use lister::{Event, Lister, Listing};
pub use movie::{Frame, Jumper, Movie, MovieFacts, MovieParts, Part, SoundFormat};
pub use places::{Place, PlaceGroup, PlaceReader, PlaceSource};
pub use player::{Look, Player, SoundOutput, SoundSource};
pub use preview::{Picture, Preview, PreviewError, PreviewSource, Previewed, Previews};
pub use source::{
    Behind, Change, DateText, DirSource, FolderWatch, ListError, OpenError, Opener, WatchError,
};
pub use stop::Stop;
pub use tools::{ArchiveKind, Tool, ToolError, Tools, UnpackTo};
pub use watcher::{Following, Pace, Signal, Watcher};
