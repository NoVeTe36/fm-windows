use std::path::Path;

use thiserror::Error;

use crate::Stop;

/// Why there is no preview of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum PreviewError {
    #[error("it no longer exists")]
    NotFound,
    #[error("access denied")]
    AccessDenied,
    #[error("another program keeps it to itself")]
    InUse,
    #[error("its content is kept online only")]
    OnlineOnly,
    #[error("it is too large")]
    TooLarge,
    #[error("its content is damaged")]
    Damaged,
    #[error("it took too long")]
    TooSlow,
    #[error("there is no preview for this")]
    NotSupported,
    #[error("nobody wants it any more")]
    Stopped,
    #[error("the system reported error {code}")]
    Other { code: u32 },
}

/// Reads files for a preview, without getting in the way of other programs.
pub trait PreviewSource: Send + Sync {
    /// Reads up to `limit` bytes from the start of a file. Never makes the system fetch a
    /// file that is kept online.
    ///
    /// # Errors
    ///
    /// Fails with [`PreviewError::OnlineOnly`] for such a file, with
    /// [`PreviewError::NotSupported`] for a link or folder, and with
    /// [`PreviewError::Stopped`] soon after `stop`.
    fn read(&self, path: &Path, limit: u64, stop: &Stop) -> Result<Vec<u8>, PreviewError>;

    /// Decodes text in the code page that programs without Unicode use here.
    fn system_text(&self, bytes: &[u8]) -> Option<String>;
}
