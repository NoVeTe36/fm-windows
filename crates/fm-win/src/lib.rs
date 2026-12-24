//! The parts of Windows the application uses, behind safe functions.

mod clipboard;
mod collation;
mod com;
mod copy;
mod dates;
mod disk;
mod drives;
mod file;
mod icons;
mod list;
mod message;
mod path;
mod preview;
mod recycle;
mod shell;
mod small;
mod watch;

pub use clipboard::WindowsClipboard;
pub use collation::WindowsCollation;
pub use dates::LocalDates;
pub use disk::WindowsDisk;
pub use icons::ShellIcons;
pub use list::WindowsSource;
pub use message::show_error;
pub use preview::WindowsPreview;
pub use recycle::ShellRecycleBin;
pub use shell::ShellOpener;
pub use watch::WindowsWatch;
