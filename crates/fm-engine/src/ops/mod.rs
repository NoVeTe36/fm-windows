//! Copying, moving and deleting.
//!
//! The rules live here and see the drive only through [`Disk`], so that tests can let every
//! single step fail. The promise: whatever happens, no file is ever lost from both places,
//! and nothing is overwritten or erased without a yes.

mod ask;
mod control;
mod disk;
mod queue;
mod run;

pub use ask::{Answer, Ask, Question, Reply};
pub use control::{Control, Progress};
pub use disk::{
    Copied, Disk, Facts, FileId, IfThere, Kind, Media, OpError, RecycleBin, Recycled, Volume,
};
pub use queue::{JobEvent, Jobs};
pub use run::{Failure, Request, Summary, run};
