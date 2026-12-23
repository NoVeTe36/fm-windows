//! The parts of Windows the application uses, behind safe functions.

mod collation;
mod dates;
mod drives;
mod list;
mod path;
mod shell;

pub use collation::WindowsCollation;
pub use dates::LocalDates;
pub use list::WindowsSource;
pub use shell::ShellOpener;
