use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::ops::ControlFlow;
use std::path::{Component, Prefix};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use fm_core::{EntryTable, Location};

use crate::{DirSource, ListError};

/// Reads that may wait on one drive or server at the same time.
///
/// Two, so that one folder that hangs does not stop the rest of a healthy drive.
const READERS_PER_VOLUME: usize = 2;

/// Batches read ahead of the window before a reader pauses.
const BATCHES_AHEAD: usize = 8;

/// How long a read may stay silent before the person is told.
const SLOW_AFTER: Duration = Duration::from_secs(2);

/// What happens while a location is read.
#[derive(Debug)]
pub enum Event {
    /// More entries.
    Batch(EntryTable),
    /// Nothing came for two seconds. Comes once at most, before anything else.
    Slow,
    /// The end; everything was read.
    Done,
    /// The end; what came before is valid but not complete.
    Failed(ListError),
}

/// A running read. Dropping it tells the reader to stop.
#[derive(Debug)]
pub struct Listing {
    pub events: Receiver<Event>,
}

/// Reads locations on threads of its own, a few per drive or server.
///
/// A thread that waits for a dead server cannot be stopped. So each volume has its own
/// small number of threads, and a dead one only holds up itself.
pub struct Lister {
    volumes: Arc<Volumes>,
    alarms: mpsc::Sender<(Instant, Weak<Job>)>,
}

impl Lister {
    pub fn new(source: Arc<dyn DirSource>) -> Self {
        let (alarms, pending) = mpsc::channel();
        // Without this thread everything still works, only nobody is told about delays.
        let _ = thread::Builder::new()
            .name("slow folder alarm".to_owned())
            .spawn(move || sound_alarms(&pending));
        Self {
            volumes: Arc::new(Volumes {
                source,
                queues: Mutex::default(),
            }),
            alarms,
        }
    }

    /// Starts reading `at` and returns at once.
    pub fn open(&self, at: Location) -> Listing {
        let (sender, events) = async_channel::bounded(BATCHES_AHEAD);
        let volume = Volume::of(&at);
        let job = Arc::new(Job {
            at,
            events: sender,
            is_answered: Mutex::new(false),
        });
        let _ = self
            .alarms
            .send((Instant::now() + SLOW_AFTER, Arc::downgrade(&job)));
        self.volumes.add(volume, job);
        Listing { events }
    }
}

struct Job {
    at: Location,
    events: Sender<Event>,
    /// Guards the first event, so that `Slow` never follows a real answer.
    is_answered: Mutex<bool>,
}

impl Job {
    fn run(&self, source: &dyn DirSource) {
        let result = source.list(&self.at, &mut |batch| self.send(Event::Batch(batch)));
        // Fails when nobody listens any more, and then nobody needs to know.
        let _ = self.send(match result {
            Ok(()) => Event::Done,
            Err(error) => Event::Failed(error),
        });
    }

    fn send(&self, event: Event) -> ControlFlow<()> {
        *lock(&self.is_answered) = true;
        match self.events.send_blocking(event) {
            Ok(()) => ControlFlow::Continue(()),
            Err(_) => ControlFlow::Break(()),
        }
    }

    fn sound_alarm(&self) {
        let is_answered = lock(&self.is_answered);
        if !*is_answered {
            // Cannot be full: nothing was sent yet.
            let _ = self.events.try_send(Event::Slow);
        }
    }
}

/// Tells silent reads that they are slow. Every alarm has the same delay, so they are due
/// in the order they come in.
fn sound_alarms(pending: &mpsc::Receiver<(Instant, Weak<Job>)>) {
    for (due, job) in pending {
        thread::sleep(due.saturating_duration_since(Instant::now()));
        if let Some(job) = job.upgrade() {
            job.sound_alarm();
        }
    }
}

/// What can hang on its own.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Volume {
    Drives,
    Drive(u8),
    /// All shares of a server, since they go silent together.
    Server(OsString),
    Other(OsString),
}

impl Volume {
    fn of(at: &Location) -> Self {
        let Some(path) = at.path() else {
            return Self::Drives;
        };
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

#[derive(Default)]
struct Queue {
    readers: usize,
    waiting: VecDeque<Arc<Job>>,
}

struct Volumes {
    source: Arc<dyn DirSource>,
    queues: Mutex<HashMap<Volume, Queue>>,
}

impl Volumes {
    fn add(self: &Arc<Self>, volume: Volume, job: Arc<Job>) {
        let mut queues = lock(&self.queues);
        let queue = queues.entry(volume.clone()).or_default();
        queue.waiting.retain(|job| !job.events.is_closed());
        queue.waiting.push_back(job);
        if queue.readers == READERS_PER_VOLUME {
            return;
        }
        let reader = Reader {
            volumes: Arc::clone(self),
            volume: volume.clone(),
            has_left: false,
        };
        queue.readers += 1;
        drop(queues);
        let spawned = thread::Builder::new()
            .name("read folder".to_owned())
            .spawn(move || reader.run());
        // A failed spawn drops the reader, which gives its place back.
        if let Err(error) = spawned {
            let code = error.raw_os_error().unwrap_or_default() as u32;
            self.fail_waiting(&volume, ListError::Other { code });
        }
    }

    /// Ends what waits for a volume that has no reader and cannot get one.
    fn fail_waiting(&self, volume: &Volume, error: ListError) {
        let abandoned = match lock(&self.queues).get_mut(volume) {
            Some(queue) if queue.readers == 0 => std::mem::take(&mut queue.waiting),
            _ => return,
        };
        for job in abandoned {
            let _ = job.send(Event::Failed(error));
        }
    }
}

/// One of the places for a thread on a volume, given back when dropped.
struct Reader {
    volumes: Arc<Volumes>,
    volume: Volume,
    has_left: bool,
}

impl Reader {
    fn run(mut self) {
        while let Some(job) = self.next() {
            job.run(&*self.volumes.source);
        }
    }

    /// The next read someone still waits for. Without one, the reader gives its place back
    /// under the same lock, so that no read is queued for a reader about to leave.
    fn next(&mut self) -> Option<Arc<Job>> {
        let mut queues = lock(&self.volumes.queues);
        let queue = queues.get_mut(&self.volume)?;
        while let Some(job) = queue.waiting.pop_front() {
            if !job.events.is_closed() {
                return Some(job);
            }
        }
        queue.readers -= 1;
        self.has_left = true;
        None
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if self.has_left {
            return;
        }
        if let Some(queue) = lock(&self.volumes.queues).get_mut(&self.volume) {
            queue.readers -= 1;
        }
    }
}

/// Locks even after a panic elsewhere: every change made under these locks is complete
/// in one step, so the data is always sound.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
