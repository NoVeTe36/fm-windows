use std::ffi::OsString;
use std::path::{Component, Path, Prefix};

use fm_core::Location;

/// What can hang on its own.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Volume {
    Drives,
    Drive(u8),
    /// All shares of a server, since they go silent together.
    Server(OsString),
    Other(OsString),
}

impl Volume {
    pub(crate) fn of(at: &Location) -> Self {
        at.path().map_or(Self::Drives, Self::of_path)
    }

    pub(crate) fn of_path(path: &Path) -> Self {
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return Self::Other(OsString::new());
        };
        match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                Self::Drive(letter.to_ascii_uppercase())
            }
            Prefix::UNC(server, _) | Prefix::VerbatimUNC(server, _) => {
                Self::Server(server.to_ascii_lowercase())
            }
            _ => Self::Other(prefix.as_os_str().to_owned()),
        }
    }
}
