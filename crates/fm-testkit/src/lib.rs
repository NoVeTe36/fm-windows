//! Made-up folders for tests: slow, silent, broken, or gone from one moment to the next.

#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, reason = "only tests use this crate")]

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};

use fm_core::{EntryTable, Location, RawEntry};
use fm_engine::{
    Change, DirSource, FolderWatch, IconKey, IconPixels, IconSource, ListError, Stop, WatchError,
};

mod clipboard;
mod disk;
mod movie;
mod places;
mod preview;
mod tools;

pub use clipboard::FakeClipboard;
pub use disk::{FakeDisk, FakePerson, Fault};
pub use movie::FakeSound;
pub use places::FakePlaces;
pub use preview::FakePreview;
pub use tools::FakeTools;

const FOLDER: u32 = 0x10;

/// What a made-up folder answers.
#[derive(Clone, Debug, Default)]
pub struct Answer {
    batches: Vec<EntryTable>,
    error: Option<ListError>,
    gate: Option<Gate>,
}

impl Answer {
    /// One batch with these names; a name ending in `\` is a folder.
    pub fn names(names: &[&str]) -> Self {
        Self::default().then(names)
    }

    pub fn error(error: ListError) -> Self {
        Self {
            error: Some(error),
            ..Self::default()
        }
    }

    /// Adds another batch.
    pub fn then(self, names: &[&str]) -> Self {
        self.then_table(table(names))
    }

    /// Adds another batch with chosen fields.
    pub fn then_table(mut self, batch: EntryTable) -> Self {
        self.batches.push(batch);
        self
    }

    /// Waits at `gate` before each batch and before the end.
    pub fn behind(mut self, gate: &Gate) -> Self {
        self.gate = Some(gate.clone());
        self
    }
}

/// A batch with these names; a name ending in `\` is a folder.
pub fn table(names: &[&str]) -> EntryTable {
    let mut table = EntryTable::default();
    for name in names {
        let (name, attributes) = match name.strip_suffix('\\') {
            Some(name) => (name, FOLDER),
            None => (*name, 0),
        };
        let name: Vec<u16> = name.encode_utf16().collect();
        table
            .push(RawEntry {
                name: &name,
                size: 0,
                modified: 0,
                attributes,
                reparse_tag: 0,
                drive: None,
            })
            .unwrap();
    }
    table
}

/// Holds readers back until the test lets them through.
#[derive(Clone, Debug, Default)]
pub struct Gate(Arc<(Mutex<usize>, Condvar)>);

impl Gate {
    /// Lets `steps` more steps happen.
    pub fn allow(&self, steps: usize) {
        let (allowed, changed) = &*self.0;
        *allowed.lock().unwrap() += steps;
        changed.notify_all();
    }

    /// Waits for a step.
    pub fn pass(&self) {
        let (allowed, changed) = &*self.0;
        let mut allowed = changed
            .wait_while(allowed.lock().unwrap(), |allowed| *allowed == 0)
            .unwrap();
        *allowed -= 1;
    }
}

/// Folders that exist only in memory. Anything not set is [`ListError::NotFound`].
#[derive(Debug, Default)]
pub struct FakeSource {
    answers: Mutex<HashMap<Location, Answer>>,
    calls: Mutex<Vec<Location>>,
    broken_off: Mutex<usize>,
}

impl FakeSource {
    /// Sets what `path` answers from now on.
    pub fn set(&self, path: impl AsRef<Path>, answer: Answer) {
        self.answers.lock().unwrap().insert(folder(path), answer);
    }

    /// Sets the list of drives.
    pub fn set_drives(&self, answer: Answer) {
        self.answers
            .lock()
            .unwrap()
            .insert(Location::Drives, answer);
    }

    pub fn remove(&self, path: impl AsRef<Path>) {
        self.answers.lock().unwrap().remove(&folder(path));
    }

    /// Every location read so far, in order.
    pub fn calls(&self) -> Vec<Location> {
        self.calls.lock().unwrap().clone()
    }

    /// How many reads the other side ended early.
    pub fn broken_off(&self) -> usize {
        *self.broken_off.lock().unwrap()
    }
}

impl DirSource for FakeSource {
    fn list(
        &self,
        at: &Location,
        batch: &mut dyn FnMut(EntryTable) -> ControlFlow<()>,
    ) -> Result<(), ListError> {
        self.calls.lock().unwrap().push(at.clone());
        let answer = self.answers.lock().unwrap().get(at).cloned();
        let answer = answer.unwrap_or(Answer::error(ListError::NotFound));
        let wait = || {
            if let Some(gate) = &answer.gate {
                gate.pass();
            }
        };
        for entries in &answer.batches {
            wait();
            if batch(entries.clone()).is_break() {
                *self.broken_off.lock().unwrap() += 1;
                return Ok(());
            }
        }
        wait();
        answer.error.map_or(Ok(()), Err)
    }

    /// Everything but servers.
    fn is_near(&self, path: &Path) -> bool {
        !path.as_os_str().as_encoded_bytes().starts_with(br"\\")
    }
}

/// Watches made-up folders: the test says when they change.
#[derive(Default)]
pub struct FakeWatch {
    answers: Mutex<HashMap<PathBuf, WatchAnswer>>,
    running: Mutex<Vec<Running>>,
    started: AtomicUsize,
    drives: Mutex<u32>,
}

struct Running {
    id: usize,
    path: PathBuf,
    /// `None` is the end.
    changes: mpsc::Sender<Option<Change>>,
}

/// What watching a made-up folder does. Without one, it works.
#[derive(Clone, Debug)]
pub enum WatchAnswer {
    Refuses(WatchError),
    /// Waits at a gate before it is ready, and hears no `stop` there.
    Hangs(Gate),
}

impl FakeWatch {
    pub fn set(&self, path: impl AsRef<Path>, answer: WatchAnswer) {
        let path = path.as_ref().to_owned();
        self.answers.lock().unwrap().insert(path, answer);
    }

    /// Lets watching `path` work again.
    pub fn clear(&self, path: impl AsRef<Path>) {
        self.answers.lock().unwrap().remove(path.as_ref());
    }

    /// How many watches were ever begun.
    pub fn started(&self) -> usize {
        self.started.load(Ordering::Relaxed)
    }

    /// Folders being watched right now, in no order.
    pub fn running(&self) -> Vec<PathBuf> {
        let running = self.running.lock().unwrap();
        running.iter().map(|watch| watch.path.clone()).collect()
    }

    /// Reports `change` to everyone who watches `path`.
    pub fn report(&self, path: impl AsRef<Path>, change: Change) {
        for watch in &*self.running.lock().unwrap() {
            if watch.path == path.as_ref() {
                let _ = watch.changes.send(Some(change));
            }
        }
    }

    /// Sets which drives there are.
    pub fn set_drives(&self, drives: u32) {
        *self.drives.lock().unwrap() = drives;
    }
}

impl FolderWatch for FakeWatch {
    fn watch(&self, at: &Path, stop: &Stop, on: &mut dyn FnMut(Change)) -> Result<(), WatchError> {
        let answer = self.answers.lock().unwrap().get(at).cloned();
        match answer {
            Some(WatchAnswer::Refuses(error)) => return Err(error),
            Some(WatchAnswer::Hangs(gate)) => gate.pass(),
            None => {}
        }
        let (sender, changes) = mpsc::channel();
        stop.on_stop(Box::new({
            let sender = sender.clone();
            move || {
                let _ = sender.send(None);
            }
        }));
        let id = self.started.fetch_add(1, Ordering::Relaxed);
        self.running.lock().unwrap().push(Running {
            id,
            path: at.to_owned(),
            changes: sender,
        });
        on(Change::Ready);
        while let Some(change) = changes.recv().unwrap() {
            on(change);
            if matches!(change, Change::Lost(_)) {
                break;
            }
        }
        self.running.lock().unwrap().retain(|watch| watch.id != id);
        Ok(())
    }

    fn drives(&self) -> u32 {
        *self.drives.lock().unwrap()
    }
}

/// Icons that are one gray square. Remembers what was asked for.
#[derive(Debug, Default)]
pub struct FakeIcons {
    asked: Mutex<Vec<IconKey>>,
    files: Option<Gate>,
}

impl FakeIcons {
    /// Icons inside files wait at `gate`.
    pub fn slow_files(gate: &Gate) -> Self {
        Self {
            files: Some(gate.clone()),
            ..Self::default()
        }
    }

    /// Every icon asked for so far, in order.
    pub fn asked(&self) -> Vec<IconKey> {
        self.asked.lock().unwrap().clone()
    }
}

impl IconSource for FakeIcons {
    fn icon(&self, key: &IconKey, size: u32) -> Option<IconPixels> {
        self.asked.lock().unwrap().push(key.clone());
        if let (IconKey::Own { .. }, Some(gate)) = (key, &self.files) {
            gate.pass();
        }
        Some(IconPixels {
            size,
            bgra: vec![128; (size * size * 4) as usize],
        })
    }
}

/// The location of a folder.
pub fn folder(path: impl AsRef<Path>) -> Location {
    Location::Folder(PathBuf::from(path.as_ref()))
}
