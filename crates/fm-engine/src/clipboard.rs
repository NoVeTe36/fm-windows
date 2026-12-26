use std::ffi::OsStr;
use std::path::PathBuf;

/// What pasting should do with the files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Copy,
    Move,
}

/// Files that a program put on the clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clip {
    /// Full paths, of things that may be gone by now.
    pub items: Vec<PathBuf>,
    pub intent: Intent,
    /// Changes with every new content of the clipboard.
    pub ticket: u32,
}

/// Why the clipboard could not be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ClipError {
    #[error("another program holds the clipboard")]
    Busy,
    #[error("the list of files on the clipboard makes no sense")]
    Broken,
    #[error("Windows reported error {code}")]
    Other { code: u32 },
}

/// The clipboard that all programs share. Every call may wait for other programs, so none
/// belongs on the thread of the window.
pub trait FileClipboard: Send + Sync {
    /// Puts files there instead of what was there before.
    ///
    /// # Errors
    ///
    /// Fails when another program holds the clipboard for too long.
    fn put(&self, items: &[PathBuf], intent: Intent) -> Result<(), ClipError>;

    /// Puts text there instead of what was there before.
    ///
    /// # Errors
    ///
    /// Fails when another program holds the clipboard for too long.
    fn put_text(&self, text: &OsStr) -> Result<(), ClipError>;

    /// The files on the clipboard, or nothing when there is something else.
    ///
    /// # Errors
    ///
    /// Fails when another program holds the clipboard or left nonsense there.
    fn get(&self) -> Result<Option<Clip>, ClipError>;

    /// Empties the clipboard, unless something new is there since `ticket`.
    ///
    /// # Errors
    ///
    /// Fails when another program holds the clipboard for too long.
    fn clear_if(&self, ticket: u32) -> Result<(), ClipError>;
}
