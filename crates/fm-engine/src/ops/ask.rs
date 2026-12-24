use std::path::PathBuf;

use super::disk::{Facts, Kind, OpError};

/// Something only the person can decide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Question {
    /// The name is taken in the new place.
    SameName {
        from: PathBuf,
        ours: Facts,
        to: PathBuf,
        theirs: Facts,
    },
    /// A moved file would lose what programs stored beside its content.
    LosesStreams {
        item: PathBuf,
    },
    /// These would be gone for good.
    Erase {
        items: Vec<PathBuf>,
        /// The person wanted the Recycle Bin, which cannot take these.
        instead_of_recycling: bool,
    },
    NoSpace {
        needed: u64,
        free: u64,
    },
    /// Nothing can go on: the drive is full or gone.
    Stuck {
        at: PathBuf,
        error: OpError,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    KeepBoth,
    Skip,
    Replace,
    /// Puts what is in one folder into the other.
    Merge,
    Erase,
    GoOn,
    Retry,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub reply: Reply,
    /// Also answers every later question of the same sort.
    pub for_all: bool,
}

impl Question {
    /// The replies that make sense. The first one destroys nothing and is what Enter means.
    pub fn replies(&self) -> &'static [Reply] {
        match self {
            Self::SameName { ours, theirs, .. } => match (ours.kind, theirs.kind) {
                (Kind::File, Kind::File) => {
                    &[Reply::KeepBoth, Reply::Skip, Reply::Replace, Reply::Cancel]
                }
                (Kind::Folder, Kind::Folder) => {
                    &[Reply::Merge, Reply::KeepBoth, Reply::Skip, Reply::Cancel]
                }
                _ => &[Reply::KeepBoth, Reply::Skip, Reply::Cancel],
            },
            Self::LosesStreams { .. } => &[Reply::Skip, Reply::GoOn, Reply::Cancel],
            Self::Erase { .. } => &[Reply::Cancel, Reply::Erase],
            Self::NoSpace { .. } => &[Reply::Cancel, Reply::GoOn],
            Self::Stuck { .. } => &[Reply::Retry, Reply::Cancel],
        }
    }

    /// Whether one answer can stand for more questions like this.
    pub fn can_repeat(&self) -> bool {
        self.sort().is_some()
    }

    /// Questions of one sort can share an answer.
    pub(super) fn sort(&self) -> Option<Sort> {
        match self {
            Self::SameName { ours, theirs, .. } => Some(match (ours.kind, theirs.kind) {
                (Kind::File, Kind::File) => Sort::Files,
                (Kind::Folder, Kind::Folder) => Sort::Folders,
                _ => Sort::Unlike,
            }),
            Self::LosesStreams { .. } => Some(Sort::Streams),
            Self::Erase { .. } | Self::NoSpace { .. } | Self::Stuck { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Sort {
    Files,
    Folders,
    Unlike,
    Streams,
}

/// Puts questions to the person.
pub trait Ask: Send + Sync {
    /// Waits for the answer. When nobody can answer any more, that is [`Reply::Cancel`].
    fn ask(&self, question: Question) -> Answer;
}
