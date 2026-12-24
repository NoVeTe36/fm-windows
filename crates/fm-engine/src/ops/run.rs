use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::hash::{BuildHasher, RandomState};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use fm_core::{check_new_name, child_path, numbered};

use super::ask::{Ask, Question, Reply, Sort};
use super::control::Control;
use super::disk::{Copied, Disk, Facts, FileId, IfThere, Kind, Media, OpError, Recycled};
use super::disk::{RecycleBin, Volume};

/// What a person wants done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Copy {
        items: Vec<PathBuf>,
        to: PathBuf,
    },
    Move {
        items: Vec<PathBuf>,
        to: PathBuf,
    },
    Recycle {
        items: Vec<PathBuf>,
    },
    /// Asks once more before anything is gone for good.
    Erase {
        items: Vec<PathBuf>,
    },
    Rename {
        item: PathBuf,
        name: OsString,
    },
    NewFolder {
        parent: PathBuf,
        name: OsString,
    },
}

/// Something that was not done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub item: PathBuf,
    /// The folder it should have come into.
    pub to: Option<PathBuf>,
    pub error: OpError,
}

/// How a job went.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Files and links that were handled, and folders that were handled in one piece.
    pub done: usize,
    pub skipped: usize,
    /// Should have gone to the Recycle Bin, but Windows erased them without being asked to.
    pub erased: usize,
    /// Copies that lack what programs stored beside the content.
    pub lost_streams: usize,
    pub failed: Vec<Failure>,
    /// Unfinished copies that could not be removed.
    pub left_behind: Vec<PathBuf>,
    /// What is new, for the window to select.
    pub added: Vec<PathBuf>,
    pub is_cancelled: bool,
}

impl Summary {
    /// What to do to try the failed things again. An original that stayed after its move is
    /// not among them.
    pub fn again(&self, request: &Request) -> Vec<Request> {
        let mut by_folder: Vec<(&Option<PathBuf>, Vec<PathBuf>)> = Vec::new();
        for failure in &self.failed {
            match by_folder.iter_mut().find(|(to, _)| *to == &failure.to) {
                Some((_, items)) => items.push(failure.item.clone()),
                None => by_folder.push((&failure.to, vec![failure.item.clone()])),
            }
        }
        by_folder
            .into_iter()
            .filter_map(|(to, items)| {
                Some(match (request, to) {
                    (Request::Copy { .. }, Some(to)) => Request::Copy {
                        items,
                        to: to.clone(),
                    },
                    (Request::Move { .. }, Some(to)) => Request::Move {
                        items,
                        to: to.clone(),
                    },
                    (Request::Recycle { .. }, _) => Request::Recycle { items },
                    (Request::Erase { .. }, _) => Request::Erase { items },
                    _ => return None,
                })
            })
            .collect()
    }
}

/// Does what `request` says and waits for the end of it. The person decides through `ask`
/// what only they can decide, and the window watches and steers through `control`.
pub fn run(
    request: &Request,
    disk: &dyn Disk,
    bin: &dyn RecycleBin,
    ask: &dyn Ask,
    control: &Control,
) -> Summary {
    let work = Work {
        disk,
        ask,
        control,
        summary: Mutex::default(),
        answers: Mutex::default(),
        retries: AtomicU64::new(0),
        arrived: Mutex::default(),
        names: Names::default(),
        hasher: RandomState::new(),
    };
    match request {
        Request::Copy { items, to } => work.transfer(items, to, false),
        Request::Move { items, to } => work.transfer(items, to, true),
        Request::Recycle { items } => work.recycle(items, bin),
        Request::Erase { items } => work.erase(items, false),
        Request::Rename { item, name } => work.rename(item, name),
        Request::NewFolder { parent, name } => work.make_folder(parent, name),
    }
    // A drive that was away for a moment may be back by now.
    let left_behind = std::mem::take(&mut work.summary().left_behind);
    for temp in left_behind {
        work.clean(&temp);
    }
    let mut summary = work
        .summary
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner);
    summary.is_cancelled |= control.is_stopped();
    summary
}

/// Why one thing was not done.
enum Halt {
    /// The person wants to leave it.
    Skip,
    Failed(OpError),
}

impl From<OpError> for Halt {
    fn from(error: OpError) -> Self {
        Self::Failed(error)
    }
}

/// What happens to everything in a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Copy,
    /// To another place on the same drive.
    Rename,
    /// To another drive: a copy, and then the source goes.
    CopyAndRemove,
    Erase,
}

impl Mode {
    fn copies(self) -> bool {
        matches!(self, Self::Copy | Self::CopyAndRemove)
    }
}

/// How something gets its new name.
#[derive(Clone, Copy, Debug)]
enum Way {
    Fresh,
    /// With this number, or the next one that is free.
    Beside(u32),
    Over(Facts),
    /// Its content goes into the folder of that name.
    Into,
}

/// A file, link or folder on its way.
struct Step {
    from: PathBuf,
    facts: Facts,
    name: OsString,
    way: Way,
    /// Nothing of the same name can be in the new place, since this job made it.
    is_alone: bool,
    parent: Option<Arc<Folder>>,
    /// The folder to go into. Empty when erasing.
    to: PathBuf,
}

/// A folder whose content is on its way.
struct Folder {
    from: PathBuf,
    facts: Facts,
    to: PathBuf,
    is_new: bool,
    parent: Option<Arc<Folder>>,
    /// Things in it that are not finished, and one more while it is being read.
    open: AtomicUsize,
    /// Nothing in it failed or was left out.
    is_whole: AtomicBool,
}

struct Work<'a> {
    disk: &'a dyn Disk,
    ask: &'a dyn Ask,
    control: &'a Control,
    summary: Mutex<Summary>,
    /// What the person said once for all. Held while they are being asked, so that there is
    /// only one question at a time.
    answers: Mutex<HashMap<Sort, Reply>>,
    /// How often the person said to try again after everything had come to a halt.
    retries: AtomicU64,
    /// Stands for every file that this job put in its new place. A hash is enough: to take
    /// another file for one of them only keeps both.
    arrived: Mutex<HashSet<u64>>,
    names: Names,
    hasher: RandomState,
}

/// The new names that threads are working on. While a copy is made in place, nobody can look
/// at it, so two files that want the same name have to come one after the other.
#[derive(Default)]
struct Names {
    held: Mutex<HashSet<String>>,
    one_is_free: Condvar,
}

/// A name that no other thread works on. Whoever has one must not ask for a second one.
struct Held<'a> {
    names: &'a Names,
    name: String,
}

impl Names {
    fn hold(&self, path: &Path) -> Held<'_> {
        let name = plain(path);
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        while held.contains(&name) {
            held = self
                .one_is_free
                .wait(held)
                .unwrap_or_else(PoisonError::into_inner);
        }
        held.insert(name.clone());
        Held { names: self, name }
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let held = self.names.held.lock();
        held.unwrap_or_else(PoisonError::into_inner)
            .remove(&self.name);
        self.names.one_is_free.notify_all();
    }
}

/// Hands files to other threads, or handles them right here.
type Submit<'a> = dyn Fn(Step) + 'a;

impl Work<'_> {
    fn summary(&self) -> MutexGuard<'_, Summary> {
        self.summary.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn answers(&self) -> MutexGuard<'_, HashMap<Sort, Reply>> {
        self.answers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn arrived(&self) -> MutexGuard<'_, HashSet<u64>> {
        self.arrived.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The same for the same file, by its number or else by its path.
    fn mark(&self, facts: &Facts, path: &Path) -> u64 {
        match facts.id {
            Some(id) => self.hasher.hash_one(id),
            None => self.hasher.hash_one(plain(path)),
        }
    }

    fn fail(&self, item: &Path, to: Option<&Path>, error: OpError) {
        let mut summary = self.summary();
        // Only the person stops a job. Whatever else ended early is a failure.
        if error == OpError::Stopped && self.control.is_stopped() {
            summary.is_cancelled = true;
        } else {
            summary.failed.push(Failure {
                item: item.to_owned(),
                to: to.map(Path::to_owned),
                error,
            });
        }
    }

    /// Asks one question at a time, unless an earlier answer already covers it.
    fn ask(&self, question: Question) -> Reply {
        let mut answers = self.answers();
        self.ask_with(&mut answers, question)
    }

    fn ask_with(&self, answers: &mut HashMap<Sort, Reply>, question: Question) -> Reply {
        if self.control.is_stopped() {
            return Reply::Cancel;
        }
        let sort = question.sort();
        if let Some(reply) = sort.and_then(|sort| answers.get(&sort)) {
            return *reply;
        }
        let allowed = question.replies();
        let answer = self.ask.ask(question);
        if answer.reply == Reply::Cancel || !allowed.contains(&answer.reply) {
            self.control.stop();
            return Reply::Cancel;
        }
        if let Some(sort) = sort.filter(|_| answer.for_all) {
            answers.insert(sort, answer.reply);
        }
        answer.reply
    }

    /// Whether to try again what everything else would fail at as well. `seen` is the number
    /// of retries before the failed attempt: a later one has already cleared the way.
    fn is_worth_another_try(&self, at: &Path, error: OpError, seen: u64) -> bool {
        let mut answers = self.answers();
        if self.retries.load(Ordering::Acquire) != seen {
            return !self.control.is_stopped();
        }
        let at = at.to_owned();
        let reply = self.ask_with(&mut answers, Question::Stuck { at, error });
        if reply == Reply::Retry {
            self.retries.fetch_add(1, Ordering::Release);
        }
        reply == Reply::Retry
    }

    /// Tries until something other than a full or silent drive is the answer.
    fn patiently<T>(
        &self,
        at: &Path,
        mut attempt: impl FnMut() -> Result<T, OpError>,
    ) -> Result<T, OpError> {
        loop {
            if self.control.go_on().is_break() {
                return Err(OpError::Stopped);
            }
            let seen = self.retries.load(Ordering::Acquire);
            match attempt() {
                Err(error) if error.stops_everything() => {
                    if !self.is_worth_another_try(at, error, seen) {
                        return Err(OpError::Stopped);
                    }
                }
                other => return other,
            }
        }
    }

    // Copying and moving.

    fn transfer(&self, items: &[PathBuf], to: &Path, is_move: bool) {
        let place = match self.patiently(to, || Place::look(self.disk, to)) {
            Ok(place) => place,
            Err(error) => {
                for item in items {
                    self.fail(item, Some(to), error);
                }
                return;
            }
        };
        let mut parents = HashMap::new();
        let mut groups: HashMap<bool, Vec<Step>> = HashMap::new();
        for item in items {
            if self.control.go_on().is_break() {
                return;
            }
            let prepared = self.patiently(item, || self.prepare(item, &place, &mut parents));
            match prepared {
                Ok((step, is_same_folder, is_same_volume)) => {
                    if is_same_folder && is_move {
                        continue;
                    }
                    let way = if is_same_folder {
                        Way::Beside(2)
                    } else {
                        Way::Fresh
                    };
                    groups
                        .entry(is_move && is_same_volume)
                        .or_default()
                        .push(Step { way, ..step });
                }
                Err(error) => self.fail(item, Some(to), error),
            }
        }
        let renamed = groups.remove(&true).unwrap_or_default();
        let mut copied = groups.remove(&false).unwrap_or_default();
        for step in renamed {
            match self.rename_step(step, &place) {
                Some(step) => copied.push(step),
                None => self.control.expect(0),
            }
        }
        if copied.is_empty() || self.control.go_on().is_break() {
            return;
        }

        let needed = self.count(&copied);
        if needed > place.volume.free {
            let free = place.volume.free;
            if self.ask(Question::NoSpace { needed, free }) != Reply::GoOn {
                return;
            }
        }
        let mode = if is_move {
            Mode::CopyAndRemove
        } else {
            Mode::Copy
        };
        // The slower side decides.
        let from = copied.first().and_then(|step| step.from.parent());
        let from = from.and_then(|from| self.disk.volume(from).ok());
        let from = from.map_or(Media::Unknown, |volume| volume.media);
        let workers = workers(mode, from).min(workers(mode, place.volume.media));
        self.walk(mode, copied, &place.volume, workers);
    }

    /// Looks at one thing to copy or move. Also tells whether it already is in the folder it
    /// should go to, and whether it is on the same volume.
    fn prepare(
        &self,
        item: &Path,
        place: &Place,
        parents: &mut HashMap<PathBuf, (PathBuf, Option<Facts>)>,
    ) -> Result<(Step, bool, bool), OpError> {
        let (Some(name), Some(parent)) = (item.file_name(), item.parent()) else {
            return Err(OpError::NotSupported);
        };
        let facts = self.disk.facts(item)?;
        if !parents.contains_key(parent) {
            let real = self.disk.resolve(parent)?;
            let known = self.disk.facts(&real).ok();
            parents.insert(parent.to_owned(), (real, known));
        }
        let (real_parent, parent_facts) = &parents[parent];
        let is_same_folder = match (parent_facts.and_then(|facts| facts.id), place.id()) {
            (Some(from), Some(to)) => from == to,
            _ => is_same_path(real_parent, &place.real),
        };
        if facts.kind == Kind::Folder && place.is_inside(&facts, &child_path(real_parent, name)) {
            return Err(OpError::IntoItself);
        }
        let is_same_volume = match facts.id {
            Some(id) => id.volume == place.volume.id,
            // Then trying to rename tells.
            None => true,
        };
        let step = Step {
            from: item.to_owned(),
            facts,
            name: name.to_owned(),
            way: Way::Fresh,
            is_alone: false,
            parent: None,
            to: place.path.clone(),
        };
        Ok((step, is_same_folder, is_same_volume))
    }

    /// Moves something on its drive. Gives it back if that needs a copy after all.
    fn rename_step(&self, step: Step, place: &Place) -> Option<Step> {
        let outcome = self.patiently_named(&step, false);
        match outcome {
            Ok(Named::At(path)) => {
                self.finish(&step, path);
                None
            }
            Ok(Named::Merge(_)) => {
                let step = Step {
                    way: Way::Into,
                    ..step
                };
                self.walk(Mode::Rename, vec![step], &place.volume, 1);
                None
            }
            Err(Halt::Failed(OpError::OtherVolume)) => Some(step),
            Err(halt) => {
                self.halt(&step, halt);
                None
            }
        }
    }

    /// Renames the thing itself into its new place. `is_listed` says that its facts come
    /// from the listing of a folder.
    fn patiently_named(&self, step: &Step, is_listed: bool) -> Result<Named, Halt> {
        let mut way = step.way;
        let mut facts = step.facts;
        if is_listed {
            facts = self.patiently(&step.from, || self.look_again(step))?;
        }
        loop {
            let seen = self.retries.load(Ordering::Acquire);
            if self.control.go_on().is_break() {
                return Err(OpError::Stopped.into());
            }
            match self.settle(&facts, step, &mut way, &|to, there| {
                self.disk.rename(&step.from, &facts, to, there)
            }) {
                Err(Halt::Failed(error)) if error.stops_everything() => {
                    if !self.is_worth_another_try(&step.from, error, seen) {
                        return Err(OpError::Stopped.into());
                    }
                }
                other => return other,
            }
        }
    }

    /// Adds up what there is to copy.
    fn count(&self, steps: &[Step]) -> u64 {
        self.control.set_counting(true);
        let mut needed = 0u64;
        let mut folders = Vec::new();
        let mut take = |path: PathBuf, facts: &Facts, folders: &mut Vec<(PathBuf, Facts)>| {
            if facts.kind == Kind::Folder {
                folders.push((path, *facts));
            } else {
                self.control.expect(facts.size);
                needed = needed.saturating_add(facts.size);
            }
        };
        for step in steps {
            take(step.from.clone(), &step.facts, &mut folders);
        }
        while let Some((folder, facts)) = folders.pop() {
            // What cannot be read is reported when its turn comes.
            let _ = self.disk.children(&folder, &facts, &mut |name, facts| {
                take(child_path(&folder, &name), &facts, &mut folders);
                self.control.go_on()
            });
            if self.control.go_on().is_break() {
                break;
            }
        }
        self.control.set_counting(false);
        needed
    }

    // Going through folders.

    /// Handles things and everything in them. Files go to as many threads as the drive likes.
    fn walk(&self, mode: Mode, steps: Vec<Step>, volume: &Volume, workers: usize) {
        if workers <= 1 {
            self.go_through(mode, steps, &|step| self.file(mode, step, volume));
            return;
        }
        // Not much more than what is being worked on, so that little is read in vain.
        let (sender, files) = async_channel::bounded::<Step>(4 * workers);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let files = files.clone();
                // With fewer threads it only takes longer.
                let _ = std::thread::Builder::new()
                    .name("change file".to_owned())
                    .spawn_scoped(scope, move || {
                        while let Ok(step) = files.recv_blocking() {
                            self.file(mode, step, volume);
                        }
                    });
            }
            drop(files);
            let submit = |step| {
                // Without any thread, nobody holds the other end.
                if let Err(refused) = sender.send_blocking(step) {
                    self.file(mode, refused.0, volume);
                }
            };
            self.go_through(mode, steps, &submit);
            drop(sender);
        });
    }

    fn go_through(&self, mode: Mode, steps: Vec<Step>, submit: &Submit<'_>) {
        // A list instead of recursion: folders can be nested thousands deep.
        let mut steps = steps;
        steps.reverse();
        while let Some(step) = steps.pop() {
            if step.facts.kind != Kind::Folder {
                submit(step);
                continue;
            }
            let folder = match self.enter(mode, &step) {
                Ok(Some(folder)) => Arc::new(folder),
                Ok(None) => {
                    self.leave(mode, step.parent);
                    continue;
                }
                Err(halt) => {
                    self.halt(&step, halt);
                    self.leave(mode, step.parent);
                    continue;
                }
            };
            let mut inside = Vec::new();
            let listed = self.patiently(&step.from, || {
                inside.clear();
                self.disk
                    .children(&step.from, &step.facts, &mut |name, facts| {
                        inside.push((name, facts));
                        self.control.go_on()
                    })
            });
            if let Err(error) = listed {
                folder.is_whole.store(false, Ordering::Relaxed);
                self.fail(&step.from, mode.copies().then_some(&*step.to), error);
            }
            for (name, facts) in inside {
                folder.open.fetch_add(1, Ordering::Relaxed);
                let inner = Step {
                    from: child_path(&step.from, &name),
                    facts,
                    name,
                    way: Way::Fresh,
                    is_alone: folder.is_new,
                    parent: Some(Arc::clone(&folder)),
                    to: folder.to.clone(),
                };
                if facts.kind == Kind::Folder {
                    steps.push(inner);
                } else {
                    submit(inner);
                }
            }
            self.leave(mode, Some(folder));
        }
    }

    /// Makes the place for what is in a folder. Gives nothing when the folder went there in
    /// one piece.
    fn enter(&self, mode: Mode, step: &Step) -> Result<Option<Folder>, Halt> {
        let (to, is_new) = match mode {
            Mode::Erase => (PathBuf::new(), false),
            Mode::Rename => match self.patiently_named(step, true)? {
                Named::At(path) => {
                    self.finish(step, path);
                    return Ok(None);
                }
                Named::Merge(path) => (path, false),
            },
            Mode::Copy | Mode::CopyAndRemove => {
                // Only the streams of files are copied with them.
                if self.will_lose_streams(step, mode == Mode::CopyAndRemove)? {
                    self.summary().lost_streams += 1;
                }
                let mut way = step.way;
                loop {
                    let target = step.target(way);
                    let made = self.patiently(&target, || {
                        let _held = self.names.hold(&target);
                        self.disk.make_folder(&target)
                    });
                    match made {
                        Ok(()) => break (target, true),
                        Err(OpError::Exists) => match self.next_way(step, way)? {
                            Next::Way(next) => way = next,
                            Next::Merge => break (target, false),
                        },
                        Err(error) => return Err(error.into()),
                    }
                }
            }
        };
        if step.parent.is_none() && mode != Mode::Erase {
            self.summary().added.push(to.clone());
        }
        Ok(Some(Folder {
            from: step.from.clone(),
            facts: step.facts,
            to,
            is_new,
            parent: step.parent.clone(),
            open: AtomicUsize::new(1),
            is_whole: AtomicBool::new(true),
        }))
    }

    /// One thing in `folder` is finished. After the last one, the folder itself is.
    fn leave(&self, mode: Mode, folder: Option<Arc<Folder>>) {
        let mut next = folder;
        while let Some(folder) = next {
            // What other threads did in the folder has happened before the last one leaves.
            if folder.open.fetch_sub(1, Ordering::AcqRel) > 1 {
                return;
            }
            let mut is_whole = folder.is_whole.load(Ordering::Relaxed);
            if folder.is_new {
                // A copy with today's date is still a good copy.
                let _ = self.disk.finish_folder(&folder.from, &folder.to);
            }
            if is_whole && mode != Mode::Copy {
                let removed = self.patiently(&folder.from, || {
                    self.disk.remove(&folder.from, &folder.facts)
                });
                if let Err(error) = removed {
                    is_whole = false;
                    self.fail(&folder.from, None, error);
                }
            }
            next = folder.parent.clone();
            if let Some(parent) = next.as_ref().filter(|_| !is_whole) {
                parent.is_whole.store(false, Ordering::Relaxed);
            }
        }
    }

    fn halt(&self, step: &Step, halt: Halt) {
        if let Some(parent) = &step.parent {
            parent.is_whole.store(false, Ordering::Relaxed);
        }
        match halt {
            Halt::Skip => self.summary().skipped += 1,
            Halt::Failed(error) => {
                let to = (!step.to.as_os_str().is_empty()).then_some(&*step.to);
                self.fail(&step.from, to, error);
            }
        }
    }

    fn finish(&self, step: &Step, path: PathBuf) {
        self.control.finish_file();
        let mut summary = self.summary();
        summary.done += 1;
        if step.parent.is_none() && !path.as_os_str().is_empty() {
            summary.added.push(path);
        }
    }

    /// What a file is by now. The listing of a folder can lag behind, for example for a
    /// file with a second name, so only the number of the file has to be the same.
    fn look_again(&self, step: &Step) -> Result<Facts, OpError> {
        let now = self.disk.facts(&step.from)?;
        let is_same = match (step.facts.id, now.id) {
            (Some(id), Some(now_id)) => id == now_id && step.facts.kind == now.kind,
            _ => step.facts.is_still(&now),
        };
        if is_same {
            Ok(now)
        } else {
            Err(OpError::Changed)
        }
    }

    fn erase_file(&self, step: &Step) -> Result<(), OpError> {
        match self.disk.remove(&step.from, &step.facts) {
            Err(OpError::Changed) => self.disk.remove(&step.from, &self.look_again(step)?),
            other => other,
        }
    }

    // One file or link.

    fn file(&self, mode: Mode, step: Step, volume: &Volume) {
        let outcome = match mode {
            Mode::Erase => self
                .patiently(&step.from, || self.erase_file(&step))
                .map(|()| PathBuf::new())
                .map_err(Halt::from),
            Mode::Rename => match self.patiently_named(&step, true) {
                Ok(Named::At(path)) => Ok(path),
                // Only folders merge.
                Ok(Named::Merge(_)) => Err(OpError::Changed.into()),
                Err(halt) => Err(halt),
            },
            Mode::Copy | Mode::CopyAndRemove => {
                self.copy_file(&step, mode == Mode::CopyAndRemove, volume)
            }
        };
        match outcome {
            Ok(path) => self.finish(&step, path),
            Err(halt) => self.halt(&step, halt),
        }
        self.leave(mode, step.parent);
    }

    /// Whether the copy will lack what is stored beside the content. A move asks about that,
    /// since the original goes.
    fn will_lose_streams(&self, step: &Step, is_move: bool) -> Result<bool, Halt> {
        let has_streams = self.patiently(&step.from, || self.disk.has_extra_streams(&step.from))?;
        if has_streams && is_move {
            let item = step.from.clone();
            match self.ask(Question::LosesStreams { item }) {
                Reply::GoOn => {}
                Reply::Cancel => return Err(OpError::Stopped.into()),
                _ => return Err(Halt::Skip),
            }
        }
        Ok(has_streams)
    }

    fn copy_file(&self, step: &Step, is_move: bool, volume: &Volume) -> Result<PathBuf, Halt> {
        if step.facts.size > volume.largest_file {
            return Err(OpError::TooLarge.into());
        }
        let is_file = step.facts.kind == Kind::File;
        let loses_streams =
            is_file && !volume.keeps_streams && self.will_lose_streams(step, is_move)?;
        let mut way = step.way;
        if !step.is_alone && matches!(way, Way::Fresh) {
            // Asks before a long copy and not after it.
            let is_taken = self.patiently(&step.to, || match self.look_at(&step.target(way)) {
                Ok(_) => Ok(true),
                Err(OpError::NotFound) => Ok(false),
                Err(error) => Err(error),
            })?;
            way = match is_taken {
                true => match self.next_way(step, way)? {
                    Next::Way(way) => way,
                    Next::Merge => return Err(OpError::Changed.into()),
                },
                false => way,
            };
        }
        // A move erases the original, so its copy is on the drive before it has its name. And a
        // drive that can be pulled out would not take back the half of a file.
        let is_in_place = is_file && !is_move && volume.media == Media::Solid;
        loop {
            if self.control.go_on().is_break() {
                return Err(OpError::Stopped.into());
            }
            let seen = self.retries.load(Ordering::Acquire);
            let copied = match self.copy_in_place(step, &mut way, is_in_place) {
                Ok(None) => self.copy_once(step, &mut way, is_move),
                Ok(Some(path)) => Ok(path),
                Err(halt) => Err(halt),
            };
            match copied {
                Err(Halt::Failed(error)) if error.stops_everything() => {
                    if !self.is_worth_another_try(&step.to, error, seen) {
                        return Err(OpError::Stopped.into());
                    }
                }
                Ok(path) => {
                    if loses_streams {
                        self.summary().lost_streams += 1;
                    }
                    return Ok(path);
                }
                halt => return halt,
            }
        }
    }

    /// Copies a small file right to its real name. Gives nothing when that is not possible.
    fn copy_in_place(
        &self,
        step: &Step,
        way: &mut Way,
        is_possible: bool,
    ) -> Result<Option<PathBuf>, Halt> {
        if !is_possible {
            return Ok(None);
        }
        while let Way::Fresh | Way::Beside(_) = way {
            let target = step.target(*way);
            let held = self.names.hold(&target);
            match self.disk.copy_in_place(&step.from, &target) {
                Ok(None) => return Ok(None),
                Ok(Some(written)) => {
                    self.arrived().insert(self.mark(&written, &target));
                    self.control.add_bytes(written.size);
                    return Ok(Some(target));
                }
                Err(OpError::Exists) => {}
                Err(error) => return Err(error.into()),
            }
            drop(held);
            match self.next_way(step, *way)? {
                Next::Way(next) => *way = next,
                Next::Merge => return Err(OpError::Changed.into()),
            }
        }
        // To take the place of another file, a copy has to be complete first.
        Ok(None)
    }

    /// What has a name in the new place, once no other thread works on that name.
    fn look_at(&self, target: &Path) -> Result<Facts, OpError> {
        let _held = self.names.hold(target);
        self.disk.facts(target)
    }

    /// Copies under a name nobody uses and gives the copy its real name at the end. The
    /// source of a move goes last.
    fn copy_once(&self, step: &Step, way: &mut Way, is_move: bool) -> Result<PathBuf, Halt> {
        let temp = child_path(&step.to, &temp_name());
        let mut counted = 0;
        let made = self.make_copy(step, &temp, way, is_move, &mut counted);
        match made {
            Ok((path, copied)) => {
                if is_move {
                    self.remove_source(step, copied);
                }
                Ok(path)
            }
            Err(halt) => {
                self.control.take_bytes(counted);
                // The name was made up here, so what has it now is the unfinished copy.
                if !matches!(halt, Halt::Failed(OpError::Exists)) {
                    self.clean(&temp);
                }
                Err(halt)
            }
        }
    }

    fn make_copy(
        &self,
        step: &Step,
        temp: &Path,
        way: &mut Way,
        is_move: bool,
        counted: &mut u64,
    ) -> Result<(PathBuf, Box<dyn Copied>), Halt> {
        let mut copied = self.disk.copy(&step.from, temp, &mut |bytes| {
            *counted += bytes;
            self.control.add_bytes(bytes);
            self.control.go_on()
        })?;
        if copied.written().size != copied.source().size || copied.source().kind != step.facts.kind
        {
            return Err(OpError::Changed.into());
        }
        if is_move {
            copied.flush()?;
        }
        match self.settle(copied.written(), step, way, &|to, there| {
            copied.rename(to, there)
        })? {
            Named::At(path) => Ok((path, copied)),
            Named::Merge(_) => Err(OpError::Changed.into()),
        }
    }

    /// The copy is safe under its real name, so whatever happens now, nothing is lost.
    fn remove_source(&self, step: &Step, copied: Box<dyn Copied>) {
        let source = *copied.source();
        let removed = copied.remove_source().or_else(|error| {
            if error.stops_everything() {
                // The drive may come back, with the file as it was.
                let removed = self.patiently(&step.from, || self.disk.remove(&step.from, &source));
                // The person gave up on the drive, and still has to know what stayed there.
                removed.map_err(|now| if now == OpError::Stopped { error } else { now })
            } else {
                Err(error)
            }
        });
        if let Err(error) = removed {
            if let Some(parent) = &step.parent {
                parent.is_whole.store(false, Ordering::Relaxed);
            }
            // Without the folder, so that nobody offers to copy it once more.
            self.fail(&step.from, None, error);
        }
    }

    fn clean(&self, temp: &Path) {
        let removed = match self.disk.facts(temp) {
            Ok(facts) => self.disk.remove(temp, &facts),
            Err(error) => Err(error),
        };
        match removed {
            Ok(()) | Err(OpError::NotFound) => {}
            Err(_) => self.summary().left_behind.push(temp.to_owned()),
        }
    }

    // Names.

    /// Lets `rename` give something its real name in the new place, and asks when that is
    /// taken. `facts` are those of the thing itself.
    fn settle(
        &self,
        facts: &Facts,
        step: &Step,
        way: &mut Way,
        rename: &dyn Fn(&Path, IfThere) -> Result<(), OpError>,
    ) -> Result<Named, Halt> {
        /// A file that others write to all the time would never be what it was.
        const TRIES: usize = 5;
        let mut tries = 0;
        loop {
            let target = step.target(*way);
            let there = match *way {
                Way::Over(theirs) => IfThere::Replace(theirs),
                Way::Fresh | Way::Beside(_) => IfThere::Fail,
                Way::Into => return Ok(Named::Merge(target)),
            };
            let held = self.names.hold(&target);
            match rename(&target, there) {
                Ok(()) => {
                    if facts.kind != Kind::Folder {
                        self.arrived().insert(self.mark(facts, &target));
                    }
                    drop(held);
                    return Ok(Named::At(target));
                }
                Err(OpError::Exists) => {}
                Err(OpError::Changed) if matches!(way, Way::Over(_)) && tries < TRIES => tries += 1,
                Err(error) => return Err(error.into()),
            }
            drop(held);
            match self.next_way(step, *way)? {
                Next::Way(next) => *way = next,
                Next::Merge => return Ok(Named::Merge(target)),
            }
        }
    }

    /// What to do after the name turned out to be taken.
    fn next_way(&self, step: &Step, way: Way) -> Result<Next, Halt> {
        if let Way::Beside(number) = way {
            let next = number.checked_add(1).ok_or(OpError::Exists)?;
            return Ok(Next::Way(Way::Beside(next)));
        }
        let to = step.target(Way::Fresh);
        let theirs = match self.patiently(&to, || self.look_at(&to)) {
            Ok(theirs) => theirs,
            // Gone again.
            Err(OpError::NotFound) => return Ok(Next::Way(Way::Fresh)),
            Err(error) => return Err(error.into()),
        };
        if theirs.kind != Kind::Folder && self.arrived().contains(&self.mark(&theirs, &to)) {
            // What the person says about files that were there before is not about this one,
            // whose original may be gone already.
            return match self.answers().get(&Sort::Files) {
                Some(Reply::Skip) => Err(Halt::Skip),
                _ => Ok(Next::Way(Way::Beside(2))),
            };
        }
        let reply = self.ask(Question::SameName {
            from: step.from.clone(),
            ours: step.facts,
            to,
            theirs,
        });
        match reply {
            Reply::KeepBoth => Ok(Next::Way(Way::Beside(2))),
            Reply::Replace => Ok(Next::Way(Way::Over(theirs))),
            Reply::Merge => Ok(Next::Merge),
            Reply::Skip => Err(Halt::Skip),
            _ => Err(OpError::Stopped.into()),
        }
    }

    // Deleting.

    fn recycle(&self, items: &[PathBuf], bin: &dyn RecycleBin) {
        for _ in items {
            self.control.expect(0);
        }
        let mut would_erase = Vec::new();
        let mut is_told = vec![false; items.len()];
        let ended = bin.recycle(items, &self.control.stop, &mut |ix, became| {
            let Some(item) = items.get(ix) else {
                return;
            };
            is_told[ix] = true;
            match became {
                Recycled::Done => {
                    self.control.finish_file();
                    self.summary().done += 1;
                }
                Recycled::Erased => {
                    self.control.finish_file();
                    self.summary().erased += 1;
                }
                Recycled::WouldErase => would_erase.push(item.clone()),
                Recycled::Failed(error) => self.fail(item, None, error),
            }
        });
        if let Err(error) = ended {
            for (item, _) in items.iter().zip(is_told).filter(|(_, is_told)| !is_told) {
                self.fail(item, None, error);
            }
        }
        if !would_erase.is_empty() && !self.control.is_stopped() {
            self.erase(&would_erase, true);
        }
    }

    fn erase(&self, items: &[PathBuf], instead_of_recycling: bool) {
        // Looked at before the question, so that only what the person means goes.
        let mut steps = Vec::new();
        for item in items {
            let Some(name) = item.file_name() else {
                self.fail(item, None, OpError::NotSupported);
                continue;
            };
            match self.patiently(item, || self.disk.facts(item)) {
                Ok(facts) => steps.push(Step {
                    from: item.clone(),
                    facts,
                    name: name.to_owned(),
                    way: Way::Fresh,
                    is_alone: false,
                    parent: None,
                    to: PathBuf::new(),
                }),
                Err(error) => self.fail(item, None, error),
            }
        }
        if steps.is_empty() {
            return;
        }
        let question = Question::Erase {
            items: steps.iter().map(|step| step.from.clone()).collect(),
            instead_of_recycling,
        };
        if self.control.is_stopped() {
            return;
        }
        let reply = self.ask.ask(question).reply;
        if reply != Reply::Erase {
            // What went to the Recycle Bin before is no reason to call the job cancelled.
            self.summary().skipped += steps.len();
            return;
        }
        let Some(folder) = steps.first().and_then(|step| step.from.parent()) else {
            return;
        };
        let folder = folder.to_owned();
        match self.patiently(&folder, || self.disk.volume(&folder)) {
            Ok(volume) => {
                self.count(&steps);
                self.walk(
                    Mode::Erase,
                    steps,
                    &volume,
                    workers(Mode::Erase, volume.media),
                );
            }
            Err(error) => {
                for step in steps {
                    self.fail(&step.from, None, error);
                }
            }
        }
    }

    // One name.

    fn rename(&self, item: &Path, name: &OsStr) {
        let units: Vec<u16> = name.encode_wide().collect();
        let renamed = match (check_new_name(&units), item.parent()) {
            (Err(_), _) => Err(OpError::NameNotAllowed),
            (_, None) => Err(OpError::NotSupported),
            (Ok(()), Some(parent)) => {
                let to = child_path(parent, name);
                self.patiently(item, || {
                    let facts = self.disk.facts(item)?;
                    self.disk.rename(item, &facts, &to, IfThere::Fail)
                })
                .map(|()| to)
            }
        };
        self.end_name(item, renamed);
    }

    fn make_folder(&self, parent: &Path, name: &OsStr) {
        let units: Vec<u16> = name.encode_wide().collect();
        let to = child_path(parent, name);
        let made = match check_new_name(&units) {
            Err(_) => Err(OpError::NameNotAllowed),
            Ok(()) => self.patiently(&to, || self.disk.make_folder(&to)),
        };
        self.end_name(&to, made.map(|()| to.clone()));
    }

    fn end_name(&self, item: &Path, ended: Result<PathBuf, OpError>) {
        match ended {
            Ok(path) => {
                let mut summary = self.summary();
                summary.done += 1;
                summary.added.push(path);
            }
            Err(error) => self.fail(item, None, error),
        }
    }
}

/// Where something ended up.
enum Named {
    At(PathBuf),
    /// Its content belongs into this folder, which is there already.
    Merge(PathBuf),
}

enum Next {
    Way(Way),
    Merge,
}

impl Step {
    fn target(&self, way: Way) -> PathBuf {
        match way {
            Way::Fresh | Way::Over(_) | Way::Into => child_path(&self.to, &self.name),
            Way::Beside(number) => {
                let name: Vec<u16> = self.name.encode_wide().collect();
                let is_folder = self.facts.kind == Kind::Folder;
                let name = numbered(&name, number, is_folder);
                child_path(&self.to, &OsString::from_wide(&name))
            }
        }
    }
}

/// The folder that things are copied or moved to.
struct Place {
    path: PathBuf,
    real: PathBuf,
    volume: Volume,
    /// The folder itself and every folder it is in.
    around: Vec<Option<FileId>>,
}

impl Place {
    fn look(disk: &dyn Disk, path: &Path) -> Result<Self, OpError> {
        let real = disk.resolve(path)?;
        let id = |folder: &Path| disk.facts(folder).ok().and_then(|facts| facts.id);
        Ok(Self {
            path: path.to_owned(),
            volume: disk.volume(path)?,
            around: real.ancestors().map(id).collect(),
            real,
        })
    }

    fn id(&self) -> Option<FileId> {
        self.around.first().copied().flatten()
    }

    /// Whether this place is `folder` or somewhere in it. Not every drive has file numbers,
    /// so the path counts as well.
    fn is_inside(&self, folder: &Facts, real_path: &Path) -> bool {
        let is_known = folder.id.is_some() && self.around.contains(&folder.id);
        is_known
            || self
                .real
                .ancestors()
                .any(|around| is_same_path(around, real_path))
    }
}

fn is_same_path(a: &Path, b: &Path) -> bool {
    plain(a) == plain(b)
}

/// The path without upper case, which most drives do not tell apart.
fn plain(path: &Path) -> String {
    path.as_os_str().to_string_lossy().to_lowercase()
}

/// How many files a drive handles well at the same time.
fn workers(mode: Mode, media: Media) -> usize {
    match media {
        // Copies in place do not wait for each other as much as renaming does.
        Media::Solid if mode == Mode::Copy => 12,
        Media::Solid => 8,
        Media::Network => 4,
        Media::Spinning | Media::Unknown => 1,
    }
}

/// A name that nothing has, for a copy that is not finished.
fn temp_name() -> OsString {
    // The seed of each hasher comes from the system's random numbers.
    let random = RandomState::new().hash_one(0);
    format!("~fm-{random:016x}.tmp").into()
}
