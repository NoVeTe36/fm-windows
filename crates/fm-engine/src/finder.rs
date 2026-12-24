use std::collections::{HashMap, VecDeque};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use fm_core::{EntryTable, Filter, Found, Location, RawEntry};

use crate::alarm::{Alarms, Answered, Slow};
use crate::volume::Volume;
use crate::{DirSource, ListError};

/// How many results one search gives at most.
pub const MOST_FOUND: usize = 100_000;

/// Searches that may have threads on one drive or server at the same time.
///
/// Two, so that one that hangs does not stop the next one on a healthy drive.
const SEARCHES_PER_VOLUME: usize = 2;

/// Threads of one search on a drive of this computer, and on anything else.
const THREADS_NEAR: usize = 4;
const THREADS_FAR: usize = 2;

/// Events ahead of the window before a search pauses.
const EVENTS_AHEAD: usize = 32;

/// How long results are collected before they are handed over.
const TOGETHER: Duration = Duration::from_millis(50);

/// How often a search says how far it is.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// How often a thread without work looks whether anybody still waits for results.
const LOOK_UP_EVERY: Duration = Duration::from_millis(250);

/// What to look for, and where.
#[derive(Clone, Debug)]
pub struct Search {
    /// Everything below this folder is searched, but not the folder's own name.
    pub root: PathBuf,
    pub filter: Filter,
    /// Without it, hidden folders are left out with everything in them.
    pub shows_hidden: bool,
}

/// What happens during a search.
#[derive(Debug)]
pub enum FindEvent {
    /// More results.
    Found(Found),
    /// How much was looked at. Comes ten times a second at most.
    Progress { folders: u64, entries: u64 },
    /// Nothing came for two seconds. Comes once at most, before anything else.
    Slow,
    /// The end.
    Done(FindSummary),
    /// The end; the folder to search in could not be read.
    Failed(ListError),
}

/// What a finished search left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindSummary {
    /// Folders that could not be read, or not to their end.
    pub unread: u64,
    /// Folders kept online, which reading would download.
    pub online_only: u64,
    /// There are more results than one search gives.
    pub is_cut: bool,
}

/// A running search. Dropping it tells the search to stop.
#[derive(Debug)]
pub struct Finding {
    pub events: Receiver<FindEvent>,
}

/// Searches folders on threads of its own. Clones share the limits per drive.
#[derive(Clone)]
pub struct Finder {
    places: Arc<Places>,
    alarms: Alarms,
}

impl Finder {
    pub fn new(source: Arc<dyn DirSource>) -> Self {
        Self {
            places: Arc::new(Places {
                source,
                volumes: Mutex::default(),
            }),
            alarms: Alarms::new(),
        }
    }

    /// Whether a search in `root` bothers no server. Asks the system, so not on the thread that
    /// draws the window.
    pub fn is_near(&self, root: &Path) -> bool {
        self.places.source.is_near(root)
    }

    /// Starts a search and returns at once.
    pub fn start(&self, search: Search) -> Finding {
        let (sender, events) = async_channel::bounded(EVENTS_AHEAD);
        let hunt = Arc::new(Hunt::new(search, sender));
        let slow: Weak<Hunt> = Arc::downgrade(&hunt);
        self.alarms.set(slow);
        self.places.add(hunt);
        Finding { events }
    }
}

/// The searches that run on a volume, and those that wait for their turn.
#[derive(Default)]
struct Queue {
    running: usize,
    waiting: VecDeque<Arc<Hunt>>,
}

struct Places {
    source: Arc<dyn DirSource>,
    volumes: Mutex<HashMap<Volume, Queue>>,
}

impl Places {
    fn add(self: &Arc<Self>, hunt: Arc<Hunt>) {
        {
            let mut volumes = lock(&self.volumes);
            let queue = volumes.entry(hunt.volume.clone()).or_default();
            queue.waiting.retain(|hunt| !hunt.is_over());
            if queue.running == SEARCHES_PER_VOLUME {
                queue.waiting.push_back(hunt);
                return;
            }
            queue.running += 1;
        }
        self.run(hunt);
    }

    /// Gives a search that has a place its first thread, which sees to the others.
    fn run(self: &Arc<Self>, hunt: Arc<Hunt>) {
        hunt.threads.store(1, Ordering::Relaxed);
        let first = Hunter {
            places: Arc::clone(self),
            hunt,
        };
        // A failed spawn drops the hunter, which ends the search.
        let _ = spawn(move || {
            first.bring_others();
            first.run();
        });
    }

    /// Gives the place of a search that is over to the next one.
    fn leave(self: &Arc<Self>, volume: &Volume) {
        let next = {
            let mut volumes = lock(&self.volumes);
            let Some(queue) = volumes.get_mut(volume) else {
                return;
            };
            queue.waiting.retain(|hunt| !hunt.is_over());
            let next = queue.waiting.pop_front();
            if next.is_none() {
                queue.running -= 1;
            }
            next
        };
        if let Some(next) = next {
            self.run(next);
        }
    }
}

fn spawn(work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    thread::Builder::new()
        .name("find files".to_owned())
        .spawn(work)
        .map(drop)
}

/// One search.
struct Hunt {
    filter: Filter,
    shows_hidden: bool,
    volume: Volume,
    pile: Mutex<Pile>,
    changed: Condvar,
    events: Sender<FindEvent>,
    answered: Answered,
    /// How many threads there are. The last one to leave ends the search.
    threads: AtomicUsize,
    found: AtomicUsize,
    folders: AtomicU64,
    entries: AtomicU64,
    unread: AtomicU64,
    online_only: AtomicU64,
    progress_at: Mutex<Instant>,
}

/// Folders still to be read. The last ones come first, which keeps the pile low.
struct Pile {
    folders: Vec<Todo>,
    /// Threads reading a folder, which may put more on the pile.
    busy: usize,
    /// How the search ended before the pile was empty.
    end: Option<End>,
}

struct Todo {
    path: PathBuf,
    is_root: bool,
}

#[derive(Clone, Copy)]
enum End {
    Full,
    Failed(ListError),
    NobodyListens,
}

impl Hunt {
    fn new(search: Search, events: Sender<FindEvent>) -> Self {
        let root = Todo {
            path: search.root,
            is_root: true,
        };
        Self {
            filter: search.filter,
            shows_hidden: search.shows_hidden,
            volume: Volume::of_path(&root.path),
            pile: Mutex::new(Pile {
                folders: vec![root],
                busy: 0,
                end: None,
            }),
            changed: Condvar::new(),
            events,
            answered: Answered::default(),
            threads: AtomicUsize::new(0),
            found: AtomicUsize::new(0),
            folders: AtomicU64::new(0),
            entries: AtomicU64::new(0),
            unread: AtomicU64::new(0),
            online_only: AtomicU64::new(0),
            progress_at: Mutex::new(Instant::now()),
        }
    }

    fn is_over(&self) -> bool {
        self.events.is_closed()
    }

    fn send(&self, event: FindEvent) -> ControlFlow<()> {
        self.answered.set();
        match self.events.send_blocking(event) {
            Ok(()) => ControlFlow::Continue(()),
            Err(_) => {
                self.end(End::NobodyListens);
                ControlFlow::Break(())
            }
        }
    }

    /// Stops all threads, each after what it is reading.
    fn end(&self, end: End) {
        let mut pile = lock(&self.pile);
        pile.end.get_or_insert(end);
        pile.folders.clear();
        self.changed.notify_all();
    }

    /// The next folder to read. Waits while others may still find some.
    fn next(&self) -> Option<(Todo, Busy<'_>)> {
        let mut pile = lock(&self.pile);
        loop {
            if pile.end.is_some() {
                return None;
            }
            if let Some(todo) = pile.folders.pop() {
                pile.busy += 1;
                return Some((todo, Busy(self)));
            }
            if pile.busy == 0 {
                return None;
            }
            if self.is_over() {
                pile.end = Some(End::NobodyListens);
                return None;
            }
            let waited = self.changed.wait_timeout(pile, LOOK_UP_EVERY);
            pile = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn has_next(&self) -> bool {
        !lock(&self.pile).folders.is_empty()
    }

    fn tell_progress(&self) {
        {
            let mut at = lock(&self.progress_at);
            if at.elapsed() < PROGRESS_EVERY {
                return;
            }
            *at = Instant::now();
        }
        self.answered.set();
        // When there is no room, the window has enough to do.
        let _ = self.events.try_send(FindEvent::Progress {
            folders: self.folders.load(Ordering::Relaxed),
            entries: self.entries.load(Ordering::Relaxed),
        });
    }

    fn finish(&self) {
        let (end, is_complete) = {
            let pile = lock(&self.pile);
            (pile.end, pile.folders.is_empty())
        };
        let event = match end {
            Some(End::NobodyListens) => return,
            Some(End::Failed(error)) => FindEvent::Failed(error),
            // There was no thread to read them.
            None if !is_complete => FindEvent::Failed(ListError::Other { code: 0 }),
            _ => FindEvent::Done(FindSummary {
                unread: self.unread.load(Ordering::Relaxed),
                online_only: self.online_only.load(Ordering::Relaxed),
                is_cut: matches!(end, Some(End::Full)),
            }),
        };
        let _ = self.send(event);
    }
}

impl Slow for Hunt {
    fn is_due(&self) {
        // Cannot be full: nothing was sent yet.
        self.answered
            .or(|| drop(self.events.try_send(FindEvent::Slow)));
    }
}

/// Reads a folder right now, until dropped.
struct Busy<'a>(&'a Hunt);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        lock(&self.0.pile).busy -= 1;
        self.0.changed.notify_all();
    }
}

/// One thread of a search.
struct Hunter {
    places: Arc<Places>,
    hunt: Arc<Hunt>,
}

impl Hunter {
    fn bring_others(&self) {
        let root = lock(&self.hunt.pile)
            .folders
            .first()
            .map(|root| root.path.clone());
        let is_near = root.is_some_and(|root| self.places.source.is_near(&root));
        let threads = if is_near { THREADS_NEAR } else { THREADS_FAR };
        for _ in 1..threads {
            self.hunt.threads.fetch_add(1, Ordering::Relaxed);
            let other = Self {
                places: Arc::clone(&self.places),
                hunt: Arc::clone(&self.hunt),
            };
            // With fewer threads it only takes longer.
            let _ = spawn(move || other.run());
        }
    }

    fn run(self) {
        let mut results = Results::new(&self.hunt);
        while let Some((todo, busy)) = self.hunt.next() {
            self.read(&todo, &mut results);
            // Whoever waits for other threads must not hold back results.
            if (results.is_due() || !self.hunt.has_next()) && results.hand_over().is_break() {
                return;
            }
            self.hunt.tell_progress();
            drop(busy);
        }
    }

    fn read(&self, todo: &Todo, results: &mut Results<'_>) {
        let hunt = &*self.hunt;
        let at = Location::Folder(todo.path.clone());
        let mut number = None;
        let result = self.places.source.list(&at, &mut |batch| {
            if hunt.is_over() {
                hunt.end(End::NobodyListens);
                return ControlFlow::Break(());
            }
            self.look_through(&at, &batch, &mut number, results)
        });
        hunt.folders.fetch_add(1, Ordering::Relaxed);
        match result {
            Ok(()) => {}
            Err(error) if todo.is_root => hunt.end(End::Failed(error)),
            // It was there a moment ago. What is gone has nothing to find.
            Err(ListError::NotFound) => {}
            Err(_) => drop(hunt.unread.fetch_add(1, Ordering::Relaxed)),
        }
    }

    fn look_through(
        &self,
        at: &Location,
        batch: &EntryTable,
        number: &mut Option<u32>,
        results: &mut Results<'_>,
    ) -> ControlFlow<()> {
        let hunt = &*self.hunt;
        hunt.entries
            .fetch_add(batch.len() as u64, Ordering::Relaxed);
        let mut inside = Vec::new();
        for entry in batch.iter() {
            if entry.is_hidden() && !hunt.shows_hidden {
                continue;
            }
            if entry.is_folder() && !entry.is_link() {
                if entry.is_cloud_only() {
                    hunt.online_only.fetch_add(1, Ordering::Relaxed);
                } else if let Location::Folder(path) = at.child(entry.name()) {
                    inside.push(Todo {
                        path,
                        is_root: false,
                    });
                }
            }
            if hunt.filter.matches_using(entry.name(), &mut results.buffer) {
                if hunt.found.fetch_add(1, Ordering::Relaxed) >= MOST_FOUND {
                    hunt.end(End::Full);
                    return ControlFlow::Break(());
                }
                results.add(at, number, entry.raw())?;
            }
        }
        if !inside.is_empty() {
            let mut pile = lock(&hunt.pile);
            if pile.end.is_some() {
                return ControlFlow::Break(());
            }
            pile.folders.append(&mut inside);
            hunt.changed.notify_all();
        }
        if results.is_due() && results.hand_over().is_break() {
            return ControlFlow::Break(());
        }
        hunt.tell_progress();
        ControlFlow::Continue(())
    }
}

impl Drop for Hunter {
    fn drop(&mut self) {
        if self.hunt.threads.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.hunt.finish();
            self.places.leave(&self.hunt.volume);
        }
    }
}

/// Results of one thread that nobody has seen yet.
struct Results<'a> {
    hunt: &'a Hunt,
    found: Found,
    handed_over: Option<Instant>,
    /// For the names being compared.
    buffer: String,
}

impl<'a> Results<'a> {
    fn new(hunt: &'a Hunt) -> Self {
        Self {
            hunt,
            found: Found::default(),
            handed_over: None,
            buffer: String::new(),
        }
    }

    /// Adds an entry of `at`, which has `number` here once anything in it was found.
    fn add(
        &mut self,
        at: &Location,
        number: &mut Option<u32>,
        entry: RawEntry<'_>,
    ) -> ControlFlow<()> {
        let added = match (*number, at) {
            // Handing over forgets the numbers.
            (Some(number), _) if self.found.folder_count() > number as usize => Ok(number),
            (_, Location::Folder(path)) => self.found.add_folder(path.clone()),
            (_, Location::Drives) => return ControlFlow::Continue(()),
        };
        let added = added.and_then(|folder| {
            *number = Some(folder);
            self.found.push(folder, entry)
        });
        if added.is_err() {
            // One batch cannot hold that much. The rest of the search is as good as before.
            self.hunt.end(End::Full);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    /// The first results go at once, later ones together.
    fn is_due(&self) -> bool {
        self.handed_over.is_none_or(|at| at.elapsed() >= TOGETHER)
    }

    fn hand_over(&mut self) -> ControlFlow<()> {
        if self.found.table().is_empty() {
            return ControlFlow::Continue(());
        }
        self.handed_over = Some(Instant::now());
        self.hunt
            .send(FindEvent::Found(std::mem::take(&mut self.found)))
    }
}

impl Drop for Results<'_> {
    /// A search that ended early still found something.
    fn drop(&mut self) {
        let _ = self.hand_over();
    }
}

/// Locks even after a panic elsewhere: every change made under these locks is complete
/// in one step, so the data is always sound.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
