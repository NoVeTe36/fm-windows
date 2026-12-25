use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use async_channel::{Receiver, Sender};
use fm_core::Location;

use crate::IconKey;

/// The parts of the list of places, in the order shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceGroup {
    /// What the person pinned in Explorer.
    Pinned,
    Drives,
    /// Shared folders that Windows is connected to or remembers.
    Network,
    /// The systems installed in the Windows Subsystem for Linux.
    Linux,
}

impl PlaceGroup {
    pub const ALL: [Self; 4] = [Self::Pinned, Self::Drives, Self::Network, Self::Linux];
}

/// Somewhere to go with one click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub name: String,
    pub at: Location,
    pub icon: IconKey,
}

/// Knows the places that Explorer shows at its side.
pub trait PlaceSource: Send + Sync {
    /// The places of a group; none when there are none or nobody can tell.
    ///
    /// May wait for a device, so not on the thread that draws the window. Sends nothing over
    /// the network to look for more.
    fn places(&self, group: PlaceGroup) -> Vec<Place>;
}

/// Reads each group on a thread of its own, so that one that hangs holds up no other.
pub struct PlaceReader {
    pub read: Receiver<(PlaceGroup, Vec<Place>)>,
    desk: Arc<Desk>,
}

struct Desk {
    source: Arc<dyn PlaceSource>,
    send: Sender<(PlaceGroup, Vec<Place>)>,
    work: Mutex<[Work; PlaceGroup::ALL.len()]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Work {
    #[default]
    None,
    Reading,
    /// What is being read may be out of date already.
    ReadingThenAgain,
}

impl PlaceReader {
    /// Reads nothing before the first [`PlaceReader::refresh`].
    pub fn new(source: Arc<dyn PlaceSource>) -> Self {
        let (send, read) = async_channel::unbounded();
        Self {
            read,
            desk: Arc::new(Desk {
                source,
                send,
                work: Mutex::default(),
            }),
        }
    }

    /// Reads every group again and returns at once. No group is ever read twice at a time.
    pub fn refresh(&self) {
        for (ix, group) in PlaceGroup::ALL.into_iter().enumerate() {
            {
                let mut work = self.desk.lock();
                if work[ix] != Work::None {
                    work[ix] = Work::ReadingThenAgain;
                    continue;
                }
                work[ix] = Work::Reading;
            }
            let desk = Arc::clone(&self.desk);
            let started = thread::Builder::new()
                .name("read places".to_owned())
                .spawn(move || desk.read(ix, group));
            if started.is_err() {
                // The list stays as it is until the next time.
                self.desk.lock()[ix] = Work::None;
            }
        }
    }
}

impl Desk {
    fn lock(&self) -> MutexGuard<'_, [Work; PlaceGroup::ALL.len()]> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read(&self, ix: usize, group: PlaceGroup) {
        loop {
            let places = self.source.places(group);
            // Fails when the window is gone.
            let is_over = self.send.send_blocking((group, places)).is_err();
            let mut work = self.lock();
            if is_over || work[ix] != Work::ReadingThenAgain {
                work[ix] = Work::None;
                return;
            }
            work[ix] = Work::Reading;
        }
    }
}
