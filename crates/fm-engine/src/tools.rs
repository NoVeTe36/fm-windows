use std::path::PathBuf;

/// What other programs, or Windows itself, can do with files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// Lets the person pick the application for one file.
    OpenWith,
    Properties,
    /// The menu of Windows, with the entries that other programs put there.
    MoreOptions,
    /// A command line in a folder.
    Terminal,
    Unpack(UnpackTo),
    Pack(ArchiveKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnpackTo {
    /// The folder that the archive is in.
    Here,
    /// A new folder beside the archive, with its name.
    OwnFolder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveKind {
    Rar,
    Zip,
}

/// Hands files to other programs. None of their code runs in this one.
pub trait Tools: Send + Sync {
    /// Whether [`Tool::Unpack`] and [`Tool::Pack`] have a program to run. Asks the system,
    /// so not on the thread that draws the window.
    fn can_archive(&self) -> bool;

    /// Starts the tool, and returns once the person can see it. Not on the thread that draws
    /// the window either.
    ///
    /// # Errors
    ///
    /// Fails when nothing was started. What goes wrong later, the tool says itself.
    fn run(&self, tool: Tool, items: &[PathBuf]) -> Result<(), ToolError>;
}

/// Why a tool did not start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ToolError {
    #[error("the file does not exist")]
    NotFound,
    #[error("the path is too long for other programs")]
    PathTooLong,
    #[error("other programs would take the name for another file")]
    OddName,
    #[error("too many files at once")]
    TooMany,
    #[error("the program is not installed")]
    NotInstalled,
    #[error("a part of another program did not answer")]
    NotAnswering,
    #[error("a part of another program broke down")]
    Broken,
    #[error("Windows reported error {code}")]
    Other { code: u32 },
}
