use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use fm_core::{EntryTable, Location};

use crate::Stop;

/// Reads the entries of a location.
pub trait DirSource: Send + Sync {
    /// Hands over the entries in batches until the end or until `batch` breaks off.
    ///
    /// This waits for the disk or the network, possibly for a minute, so it must not run
    /// on the thread that draws the window.
    ///
    /// # Errors
    ///
    /// Fails when the location cannot be read. Batches handed over before that are valid.
    fn list(
        &self,
        at: &Location,
        batch: &mut dyn FnMut(EntryTable) -> ControlFlow<()>,
    ) -> Result<(), ListError>;

    /// Whether `path` is on a drive that is connected directly, so that reading many folders
    /// there bothers nobody. Waits for no server.
    fn is_near(&self, path: &Path) -> bool;
}

/// Why a location could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ListError {
    #[error("the folder does not exist")]
    NotFound,
    #[error("access to the folder was denied")]
    AccessDenied,
    #[error("this is not a folder")]
    NotAFolder,
    #[error("the server or device does not answer")]
    Unreachable,
    #[error("Windows reported error {code}")]
    Other { code: u32 },
}

/// Tells when a folder changes, without saying what changed.
pub trait FolderWatch: Send + Sync {
    /// Reports changes of the entries of `at` until `stop` or until the folder is lost.
    ///
    /// Waits all that time, so it needs a thread of its own.
    ///
    /// # Errors
    ///
    /// Fails when the folder cannot be watched, now or any more.
    fn watch(&self, at: &Path, stop: &Stop, on: &mut dyn FnMut(Change)) -> Result<(), WatchError>;

    /// The drives there are, one bit per letter from `A` on. Waits for no device.
    fn drives(&self) -> u32;
}

/// What happens to a watched folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Comes first: every change from now on is reported.
    Ready,
    /// Something is different. One report can stand for many changes.
    Changed,
    /// Comes last: the folder is gone or out of reach.
    Lost(ListError),
}

/// Why a folder is not watched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WatchError {
    #[error("this place cannot be watched")]
    NotSupported,
    #[error(transparent)]
    Failed(#[from] ListError),
}

/// Opens files with the application the person has chosen for them.
pub trait Opener: Send + Sync {
    /// Opens `path`. Waits while Windows asks the person something, so not on the thread
    /// that draws the window.
    ///
    /// # Errors
    ///
    /// Fails when nothing was opened, except when the person decided so.
    fn open(&self, path: &Path) -> Result<(), OpenError>;

    /// Finds where a link leads that Windows does not count as a folder. May ask another
    /// system, so not on the thread that draws the window either.
    ///
    /// # Errors
    ///
    /// Fails with [`OpenError::DeadLink`] when nothing is there, or nobody can tell.
    fn follow(&self, link: &Path) -> Result<Behind, OpenError>;
}

/// What a link leads to, with the path that Windows can use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Behind {
    Folder(PathBuf),
    File(PathBuf),
}

/// Why a file could not be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    #[error("the file does not exist")]
    NotFound,
    #[error("access to the file was denied")]
    AccessDenied,
    #[error("no application is set for this kind of file")]
    NoApplication,
    #[error("the link leads nowhere")]
    DeadLink,
    #[error("the path is too long for other applications")]
    PathTooLong,
    #[error("Windows reported error {code}")]
    Other { code: u32 },
}

/// Writes dates the way the person has set in Windows.
pub trait DateText: Send + Sync {
    /// The date and time of a `FILETIME`, or nothing for 0.
    fn date(&self, modified: i64) -> String;
}
