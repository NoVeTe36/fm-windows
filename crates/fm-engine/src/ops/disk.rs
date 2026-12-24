use std::ffi::OsString;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use crate::Stop;

/// What tells one file from every other on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileId {
    pub volume: u64,
    pub file: u128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    /// Points at something else, such as a junction. Never entered, only handled itself.
    Link,
}

/// What a file is right now, enough to tell later whether it is still the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    /// Some servers and drives give none.
    pub id: Option<FileId>,
    pub kind: Kind,
    pub size: u64,
    /// As a Windows `FILETIME`.
    pub modified: i64,
    pub attributes: u32,
}

impl Facts {
    /// Whether `now` can be the same thing, unchanged. A folder may hold something else.
    pub fn is_still(&self, now: &Self) -> bool {
        let is_same_id = match (self.id, now.id) {
            (Some(id), Some(now)) => id == now,
            _ => true,
        };
        let is_same_content = self.size == now.size && self.modified == now.modified;
        is_same_id && self.kind == now.kind && (self.kind == Kind::Folder || is_same_content)
    }
}

/// How a drive likes to be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Media {
    Solid,
    Spinning,
    Network,
    Unknown,
}

/// The drive or share that holds a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume {
    /// The same number as in the [`FileId`] of everything on it.
    pub id: u64,
    /// Bytes this person may still write.
    pub free: u64,
    /// Size of the largest file that fits the file system.
    pub largest_file: u64,
    /// Whether files keep what programs store beside their content.
    pub keeps_streams: bool,
    pub media: Media,
}

/// What to do when the new name is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IfThere {
    /// Fails with [`OpError::Exists`].
    Fail,
    /// Takes the place of this file, and fails with [`OpError::Changed`] if it is no longer
    /// what is there.
    Replace(Facts),
}

/// Changes files. Every call can take long, so none belongs on the thread of the window.
///
/// No call follows a link in the last part of a path, and none overwrites anything unless it
/// says so.
pub trait Disk: Send + Sync {
    /// # Errors
    ///
    /// Fails when nothing is there or when it cannot be read.
    fn facts(&self, path: &Path) -> Result<Facts, OpError>;

    /// The path of a folder with every link on the way replaced by what it points at.
    ///
    /// # Errors
    ///
    /// Fails when the folder cannot be opened.
    fn resolve(&self, folder: &Path) -> Result<PathBuf, OpError>;

    /// Hands over what is in `folder` until the end or until `each` breaks off, if it is
    /// still the folder that is `expected`.
    ///
    /// # Errors
    ///
    /// Fails with [`OpError::Changed`] when something else has the name by now, and when the
    /// folder cannot be read to the end.
    fn children(
        &self,
        folder: &Path,
        expected: &Facts,
        each: &mut dyn FnMut(OsString, Facts) -> ControlFlow<()>,
    ) -> Result<(), OpError>;

    /// # Errors
    ///
    /// Fails when the drive does not answer.
    fn volume(&self, folder: &Path) -> Result<Volume, OpError>;

    /// Whether a file or folder has more than its content, apart from the mark of a download.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be read.
    fn has_extra_streams(&self, path: &Path) -> Result<bool, OpError>;

    /// Copies a file or a link to a name where nothing is yet. `on` hears how many more
    /// bytes were copied, and ends the copy by breaking off.
    ///
    /// Nobody else can write to the source for as long as the result exists. The caller
    /// removes what is left at `temp` after a failure.
    ///
    /// # Errors
    ///
    /// Fails with [`OpError::Stopped`] when `on` breaks off.
    fn copy(
        &self,
        from: &Path,
        temp: &Path,
        on: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<Box<dyn Copied>, OpError>;

    /// Copies a small file right to its real name, where nothing is yet. Until the copy is
    /// complete, nobody else can open it, and it goes away by itself when it fails or when the
    /// program ends. Only a power cut can leave a part of it.
    ///
    /// Gives nothing, and does nothing, for a file that has to be copied in the other way.
    ///
    /// # Errors
    ///
    /// Fails with [`OpError::Exists`] when anything has the name.
    fn copy_in_place(&self, from: &Path, to: &Path) -> Result<Option<Facts>, OpError>;

    /// # Errors
    ///
    /// Fails with [`OpError::Exists`] when anything has the name.
    fn make_folder(&self, path: &Path) -> Result<(), OpError>;

    /// Gives a copied folder the times and attributes of the original.
    ///
    /// # Errors
    ///
    /// Fails when one of the two is gone or does not allow it.
    fn finish_folder(&self, from: &Path, to: &Path) -> Result<(), OpError>;

    /// Gives `from` another path on the same volume, if it is still what is `expected`.
    ///
    /// # Errors
    ///
    /// Fails with [`OpError::OtherVolume`] when that needs a copy.
    fn rename(
        &self,
        from: &Path,
        expected: &Facts,
        to: &Path,
        there: IfThere,
    ) -> Result<(), OpError>;

    /// Erases a file, a link or an empty folder for good, if it is still what is `expected`.
    ///
    /// # Errors
    ///
    /// Fails with [`OpError::Changed`] when something else has the name by now.
    fn remove(&self, path: &Path, expected: &Facts) -> Result<(), OpError>;
}

/// A finished copy, whose source cannot change until this is dropped.
pub trait Copied: Send {
    fn source(&self) -> &Facts;

    fn written(&self) -> &Facts;

    /// Waits until the copy is really on the drive.
    ///
    /// # Errors
    ///
    /// Fails when the drive could not take it.
    fn flush(&mut self) -> Result<(), OpError>;

    /// Gives the copy its real name, on the same volume.
    ///
    /// # Errors
    ///
    /// Fails when `there` does not allow it. The copy keeps the name it has.
    fn rename(&self, to: &Path, there: IfThere) -> Result<(), OpError>;

    /// Erases the source.
    ///
    /// # Errors
    ///
    /// Fails when the source stays.
    fn remove_source(self: Box<Self>) -> Result<(), OpError>;
}

/// What became of something that should go to the Recycle Bin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recycled {
    Done,
    /// Not touched: it could only be erased.
    WouldErase,
    /// Windows erased it all the same.
    Erased,
    Failed(OpError),
}

pub trait RecycleBin: Send + Sync {
    /// Moves files and folders to the Recycle Bin and says once for each what became of it,
    /// by its position in `items`.
    ///
    /// # Errors
    ///
    /// Fails when the rest of the items was not even tried.
    fn recycle(
        &self,
        items: &[PathBuf],
        stop: &Stop,
        on: &mut dyn FnMut(usize, Recycled),
    ) -> Result<(), OpError>;
}

/// Why something was not done.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OpError {
    #[error("it is not there any more")]
    NotFound,
    #[error("the name is taken")]
    Exists,
    #[error("it is not what it was")]
    Changed,
    #[error("access was denied")]
    AccessDenied,
    #[error("another program uses it")]
    InUse,
    #[error("the drive is full")]
    DiskFull,
    #[error("the drive or server does not answer")]
    Disconnected,
    #[error("the new place is on another drive")]
    OtherVolume,
    #[error("the file is too large for the file system")]
    TooLarge,
    #[error("the name is not allowed")]
    NameNotAllowed,
    #[error("a folder cannot go into itself")]
    IntoItself,
    #[error("the folder is not empty")]
    NotEmpty,
    #[error("the drive cannot do that")]
    NotSupported,
    #[error("the person stopped it")]
    Stopped,
    #[error("Windows reported error {code}")]
    Other { code: u32 },
}

impl OpError {
    /// Whether every other file would fail in the same way until a person does something.
    pub fn stops_everything(self) -> bool {
        matches!(self, Self::DiskFull | Self::Disconnected)
    }
}
