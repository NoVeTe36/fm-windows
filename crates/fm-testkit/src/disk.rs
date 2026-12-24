//! Drives that exist only in memory and fail exactly when a test wants it.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::ops::ControlFlow;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use fm_engine::Stop;
use fm_engine::ops::{
    Answer, Ask, Copied, Disk, Facts, FileId, IfThere, Kind, Media, OpError, Question, RecycleBin,
    Recycled, Reply, Volume,
};

/// What goes wrong at one call.
#[derive(Clone)]
pub enum Fault {
    /// This one call fails.
    Error(OpError),
    /// This and every later call fails, as if the program had been killed.
    Gone,
    /// Something else happens just before the call.
    First(Arc<dyn Fn() + Send + Sync>),
}

/// Drives in memory. Names follow the rules of Windows, so `A` and `a` are the same unless a
/// drive says otherwise.
#[derive(Clone, Default)]
pub struct FakeDisk(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    drives: BTreeMap<String, Drive>,
    nodes: BTreeMap<u128, Node>,
    next: u128,
    clock: i64,
    calls: Vec<String>,
    faults: BTreeMap<usize, Fault>,
    /// What happens just before the first call of this name.
    ahead: Vec<(String, Arc<dyn Fn() + Send + Sync>)>,
    is_gone: bool,
    cuts_copies: bool,
    is_unplugged: bool,
    lists_late: bool,
    shaken: Option<u64>,
    locked: Vec<u128>,
    copies_in_place: bool,
    /// Copies that go away unless they get finished. Nobody can open them.
    unfinished: Vec<u128>,
    recycled: Vec<PathBuf>,
}

#[derive(Clone)]
struct Drive {
    root: u128,
    volume: Volume,
    is_case_sensitive: bool,
    has_ids: bool,
    has_bin: bool,
}

#[derive(Clone)]
struct Node {
    parent: u128,
    name: String,
    kind: Kind,
    content: String,
    /// Where a link points.
    target: PathBuf,
    has_streams: bool,
    modified: i64,
    drive: String,
}

type Outcome<T> = Result<T, OpError>;

impl FakeDisk {
    /// `C:` and `D:`, two ordinary drives.
    pub fn new() -> Self {
        let disk = Self::default();
        disk.add_drive("C:");
        disk.add_drive("D:");
        disk
    }

    pub fn add_drive(&self, name: &str) {
        self.with(|state| {
            let root = state.new_node(0, "", Kind::Folder, name);
            let volume = Volume {
                id: root as u64,
                free: 1 << 40,
                largest_file: u64::MAX,
                keeps_streams: true,
                media: Media::Unknown,
            };
            let drive = Drive {
                root,
                volume,
                is_case_sensitive: false,
                has_ids: true,
                has_bin: true,
            };
            state.drives.insert(name.to_owned(), drive);
        });
    }

    /// Another letter for all of `drive`, as `subst` gives one.
    pub fn give_second_letter(&self, letter: &str, drive: &str) {
        self.with(|state| {
            let same = state.drives[drive].clone();
            state.drives.insert(letter.to_owned(), same);
        });
    }

    /// Every call fails with [`OpError::Disconnected`] while the drives are unplugged.
    pub fn unplug(&self, is_unplugged: bool) {
        self.with(|state| state.is_unplugged = is_unplugged);
    }

    /// From now on listings tell another time than the files themselves, as Windows does for
    /// a file with two names.
    pub fn list_late(&self) {
        self.with(|state| state.lists_late = true);
    }

    /// Lets threads come in another order for each `seed`.
    pub fn shake(&self, seed: u64) {
        self.with(|state| state.shaken = Some(seed));
    }

    /// Makes `D:` a drive where small files can be copied right to their real name.
    pub fn allow_in_place(&self) {
        self.with(|state| state.copies_in_place = true);
        self.set_volume("D:", |volume| volume.media = Media::Solid);
    }

    /// From now on every copy lacks its second half, and nothing says so.
    pub fn cut_copies(&self) {
        self.with(|state| state.cuts_copies = true);
    }

    /// Changes what a drive is like.
    pub fn set_volume(&self, drive: &str, change: impl FnOnce(&mut Volume)) {
        self.with(|state| change(&mut state.drives.get_mut(drive).unwrap().volume));
    }

    pub fn tell_case_apart(&self, drive: &str) {
        self.with(|state| state.drives.get_mut(drive).unwrap().is_case_sensitive = true);
    }

    pub fn give_no_ids(&self, drive: &str) {
        self.with(|state| state.drives.get_mut(drive).unwrap().has_ids = false);
    }

    pub fn have_no_bin(&self, drive: &str) {
        self.with(|state| state.drives.get_mut(drive).unwrap().has_bin = false);
    }

    /// Makes or changes a file, and the folders it is in.
    pub fn file(&self, path: &str, content: &str) {
        self.with(|state| {
            let node = state.make(Path::new(path), Kind::File);
            state.clock += 1;
            let modified = state.clock;
            let node = state.nodes.get_mut(&node).unwrap();
            content.clone_into(&mut node.content);
            node.modified = modified;
        });
    }

    pub fn folder(&self, path: &str) {
        self.with(|state| {
            state.make(Path::new(path), Kind::Folder);
        });
    }

    pub fn link(&self, path: &str, target: &str) {
        self.with(|state| {
            let node = state.make(Path::new(path), Kind::Link);
            state.nodes.get_mut(&node).unwrap().target = target.into();
        });
    }

    /// Gives a file a stream beside its content.
    pub fn add_stream(&self, path: &str) {
        self.with(|state| {
            let node = state.find(Path::new(path)).unwrap();
            state.nodes.get_mut(&node).unwrap().has_streams = true;
        });
    }

    /// Takes something away without counting as a call.
    pub fn take(&self, path: &str) {
        self.with(|state| {
            let node = state.find(Path::new(path)).unwrap();
            state.nodes.remove(&node);
        });
    }

    /// Another program has the file open until [`Self::unlock`].
    pub fn lock(&self, path: &str) {
        self.with(|state| {
            let node = state.find(Path::new(path)).unwrap();
            state.locked.push(node);
        });
    }

    pub fn unlock(&self) {
        self.with(|state| state.locked.clear());
    }

    /// Every file, link and empty folder with its content, sorted by path.
    pub fn tree(&self) -> Vec<String> {
        self.with(|state| {
            let mut lines: Vec<_> = state
                .nodes
                .iter()
                .filter(|(_, node)| node.parent != 0)
                .filter_map(|(id, node)| {
                    let path = state.path_of(*id);
                    match node.kind {
                        Kind::File => Some(format!("{path} = {}", node.content)),
                        Kind::Link => Some(format!("{path} -> {}", node.target.display())),
                        Kind::Folder => {
                            let is_empty = state.nodes.values().all(|inner| inner.parent != *id);
                            is_empty.then(|| format!("{path}\\"))
                        }
                    }
                })
                .collect();
            lines.sort();
            lines
        })
    }

    /// Lets the call number `n`, counted from 1, go wrong.
    pub fn fail_at(&self, n: usize, fault: Fault) {
        self.with(|state| drop(state.faults.insert(n, fault)));
    }

    /// Lets something happen just before the next call of `name`.
    pub fn before(&self, name: &str, act: impl Fn() + Send + Sync + 'static) {
        self.with(|state| state.ahead.push((name.to_owned(), Arc::new(act))));
    }

    /// The names of all calls so far, with the last part of the path.
    pub fn calls(&self) -> Vec<String> {
        self.with(|state| state.calls.clone())
    }

    pub fn recycled(&self) -> Vec<PathBuf> {
        self.with(|state| state.recycled.clone())
    }

    fn with<T>(&self, act: impl FnOnce(&mut State) -> T) -> T {
        act(&mut self.0.lock().unwrap())
    }

    /// Counts a call and lets it go wrong if it should.
    fn call(&self, name: &str, path: &Path) -> Outcome<()> {
        let (fault, ahead, is_gone, pause) = self.with(|state| {
            let last = path.file_name().unwrap_or(path.as_os_str());
            state
                .calls
                .push(format!("{name} {}", last.to_string_lossy()));
            let n = state.calls.len();
            let ahead = state.ahead.iter().position(|(ahead, _)| ahead == name);
            let ahead = ahead.map(|ix| state.ahead.remove(ix).1);
            // A cheap way to unlike numbers for every call and seed.
            let pause = state.shaken.map_or(0, |seed| {
                (seed + n as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 60
            });
            (state.faults.remove(&n), ahead, state.is_gone, pause)
        });
        for _ in 0..pause {
            std::thread::yield_now();
        }
        if is_gone {
            return Err(OpError::Other { code: 0 });
        }
        if let Some(act) = ahead {
            act();
        }
        if self.with(|state| state.is_unplugged) {
            return Err(OpError::Disconnected);
        }
        match fault {
            None => Ok(()),
            Some(Fault::Error(error)) => Err(error),
            Some(Fault::Gone) => {
                self.with(|state| state.is_gone = true);
                Err(OpError::Other { code: 0 })
            }
            Some(Fault::First(act)) => {
                act();
                Ok(())
            }
        }
    }
}

/// Answers every question by a rule and remembers the questions.
pub struct FakePerson<F> {
    rule: F,
    asked: Mutex<Vec<Question>>,
}

impl<F: Fn(&Question) -> Reply + Send + Sync> FakePerson<F> {
    pub fn new(rule: F) -> Self {
        Self {
            rule,
            asked: Mutex::default(),
        }
    }

    pub fn asked(&self) -> Vec<Question> {
        self.asked.lock().unwrap().clone()
    }
}

impl<F: Fn(&Question) -> Reply + Send + Sync> Ask for FakePerson<F> {
    fn ask(&self, question: Question) -> Answer {
        let reply = (self.rule)(&question);
        self.asked.lock().unwrap().push(question);
        Answer {
            reply,
            for_all: false,
        }
    }
}

impl State {
    fn new_node(&mut self, parent: u128, name: &str, kind: Kind, drive: &str) -> u128 {
        self.next += 1;
        self.clock += 1;
        self.nodes.insert(
            self.next,
            Node {
                parent,
                name: name.to_owned(),
                kind,
                content: String::new(),
                target: PathBuf::new(),
                has_streams: false,
                modified: self.clock,
                drive: drive.to_owned(),
            },
        );
        self.next
    }

    fn child(&self, parent: u128, name: &str) -> Option<u128> {
        let is_case_sensitive = self.drives[&self.nodes[&parent].drive].is_case_sensitive;
        let is_named = |node: &Node| {
            node.name == name
                || !is_case_sensitive && node.name.to_lowercase() == name.to_lowercase()
        };
        let mut found = self.nodes.iter();
        found
            .find(|(_, node)| node.parent == parent && is_named(node))
            .map(|(id, _)| *id)
    }

    /// Fails when something has the name.
    fn is_free(&self, parent: u128, name: &str) -> Outcome<()> {
        match self.child(parent, name) {
            Some(theirs) if self.unfinished.contains(&theirs) => Err(OpError::AccessDenied),
            Some(_) => Err(OpError::Exists),
            None => Ok(()),
        }
    }

    /// Follows links on the way, but not at the end.
    fn find(&self, path: &Path) -> Outcome<u128> {
        let (parent, name) = self.parent_of(path)?;
        match name {
            Some(name) => match self.child(parent, &name).ok_or(OpError::NotFound)? {
                node if self.unfinished.contains(&node) => Err(OpError::AccessDenied),
                node => Ok(node),
            },
            None => Ok(parent),
        }
    }

    fn follow(&self, path: &Path) -> Outcome<u128> {
        let node = self.find(path)?;
        match self.nodes[&node].kind {
            Kind::Link => self.follow(&self.nodes[&node].target),
            _ => Ok(node),
        }
    }

    /// The folder of the last part of a path, and that part. A drive has only the folder.
    fn parent_of(&self, path: &Path) -> Outcome<(u128, Option<String>)> {
        let mut parts = path.components();
        let drive = match parts.next() {
            Some(Component::Prefix(drive)) => drive.as_os_str().to_string_lossy().into_owned(),
            _ => panic!("not a full path: {path:?}"),
        };
        let root = self.drives.get(&drive).ok_or(OpError::Disconnected)?.root;
        if path.file_name().is_none() {
            return Ok((root, None));
        }
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        let parent = self.follow(path.parent().unwrap())?;
        if self.nodes[&parent].kind != Kind::Folder {
            return Err(OpError::NotFound);
        }
        Ok((parent, Some(name)))
    }

    fn make(&mut self, path: &Path, kind: Kind) -> u128 {
        if let Some(parent) = path.parent().filter(|parent| self.find(parent).is_err()) {
            self.make(parent, Kind::Folder);
        }
        let (parent, name) = self.parent_of(path).unwrap();
        let name = name.unwrap();
        self.child(parent, &name).unwrap_or_else(|| {
            let drive = self.nodes[&parent].drive.clone();
            self.new_node(parent, &name, kind, &drive)
        })
    }

    fn path_of(&self, id: u128) -> String {
        let node = &self.nodes[&id];
        if node.parent == 0 {
            return node.drive.clone();
        }
        match self.nodes.get(&node.parent) {
            Some(_) => format!("{}\\{}", self.path_of(node.parent), node.name),
            None => format!("lost\\{}", node.name),
        }
    }

    fn facts(&self, id: u128) -> Facts {
        let node = &self.nodes[&id];
        let drive = &self.drives[&node.drive];
        Facts {
            id: drive.has_ids.then_some(FileId {
                volume: drive.volume.id,
                file: id,
            }),
            kind: node.kind,
            size: node.content.len() as u64,
            modified: node.modified,
            attributes: 0,
        }
    }

    fn remove(&mut self, id: u128) -> Outcome<()> {
        if self.nodes.values().any(|node| node.parent == id) {
            return Err(OpError::NotEmpty);
        }
        if self.locked.contains(&id) {
            return Err(OpError::InUse);
        }
        self.nodes.remove(&id);
        Ok(())
    }

    fn rename(&mut self, id: u128, to: &Path, there: IfThere) -> Outcome<()> {
        if self.locked.contains(&id) {
            return Err(OpError::InUse);
        }
        let (parent, name) = self.parent_of(to)?;
        let drive = &self.nodes.get(&id).ok_or(OpError::NotFound)?.drive;
        if self.nodes[&parent].drive != *drive {
            return Err(OpError::OtherVolume);
        }
        let name = name.unwrap();
        let theirs = self.child(parent, &name).filter(|theirs| *theirs != id);
        match (there, theirs) {
            (IfThere::Fail, Some(_)) => return self.is_free(parent, &name),
            (IfThere::Replace(_), None) => return Err(OpError::Changed),
            (IfThere::Replace(expected), Some(theirs)) => {
                if !expected.is_still(&self.facts(theirs)) {
                    return Err(OpError::Changed);
                }
                self.remove(theirs)?;
            }
            (IfThere::Fail, None) => {}
        }
        let node = self.nodes.get_mut(&id).unwrap();
        node.parent = parent;
        node.name = name;
        Ok(())
    }

    /// Takes a whole folder away.
    fn remove_all(&mut self, id: u128) {
        let inside: Vec<_> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.parent == id)
            .map(|(id, _)| *id)
            .collect();
        for inner in inside {
            self.remove_all(inner);
        }
        self.nodes.remove(&id);
    }
}

impl Disk for FakeDisk {
    fn facts(&self, path: &Path) -> Outcome<Facts> {
        self.call("facts", path)?;
        self.with(|state| Ok(state.facts(state.find(path)?)))
    }

    fn resolve(&self, folder: &Path) -> Outcome<PathBuf> {
        self.call("resolve", folder)?;
        self.with(|state| {
            let path = state.path_of(state.follow(folder)?);
            let letter = &folder.to_str().unwrap()[..2];
            let is_same_drive = state.drives[letter].root == state.drives[&path[..2]].root;
            let letter = if is_same_drive { letter } else { &path[..2] };
            let rest = if path.len() == 2 { r"\" } else { &path[2..] };
            Ok(format!("{letter}{rest}").into())
        })
    }

    fn children(
        &self,
        folder: &Path,
        expected: &Facts,
        each: &mut dyn FnMut(OsString, Facts) -> ControlFlow<()>,
    ) -> Outcome<()> {
        self.call("children", folder)?;
        let children: Vec<_> = self.with(|state| {
            let folder = state.find(folder)?;
            if !expected.is_still(&state.facts(folder)) {
                return Err(OpError::Changed);
            }
            let children = state.nodes.iter().filter(|(_, node)| node.parent == folder);
            Ok(children
                .map(|(id, node)| {
                    let mut facts = state.facts(*id);
                    facts.modified -= i64::from(state.lists_late);
                    (OsString::from(&node.name), facts)
                })
                .collect())
        })?;
        for (name, facts) in children {
            if each(name, facts).is_break() {
                break;
            }
        }
        // Reading a folder can also fail at the end.
        self.call("children end", folder)
    }

    fn volume(&self, folder: &Path) -> Outcome<Volume> {
        self.call("volume", folder)?;
        self.with(|state| {
            let drive = &state.nodes[&state.follow(folder)?].drive;
            Ok(state.drives[drive].volume)
        })
    }

    fn has_extra_streams(&self, path: &Path) -> Outcome<bool> {
        self.call("streams", path)?;
        self.with(|state| Ok(state.nodes[&state.find(path)?].has_streams))
    }

    fn copy(
        &self,
        from: &Path,
        temp: &Path,
        on: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Outcome<Box<dyn Copied>> {
        self.call("copy", from)?;
        let (source, copy, original) = self.with(|state| {
            let source = state.find(from)?;
            if state.locked.contains(&source) {
                return Err(OpError::InUse);
            }
            let (parent, name) = state.parent_of(temp)?;
            let name = name.unwrap();
            state.is_free(parent, &name)?;
            let original = state.nodes[&source].clone();
            let drive = state.nodes[&parent].drive.clone();
            let copy = state.new_node(parent, &name, original.kind, &drive);
            state.locked.push(source);
            Ok((source, copy, original))
        })?;
        let mut copied = FakeCopied {
            disk: self.clone(),
            path: from.to_owned(),
            source,
            copy,
            source_facts: self.with(|state| state.facts(source)),
            copy_facts: self.with(|state| state.facts(copy)),
        };
        let write = |part: &str| {
            self.with(|state| {
                if let Some(copy) = state.nodes.get_mut(&copy) {
                    part.clone_into(&mut copy.content);
                }
            });
        };
        // In two halves, so that a failure in between leaves half a file.
        let half = original.content.len() / 2;
        write(&original.content[..half]);
        self.call("copy half", from)?;
        if on(half as u64).is_break() {
            return Err(OpError::Stopped);
        }
        if !self.with(|state| state.cuts_copies) {
            write(&original.content);
        }
        if on((original.content.len() - half) as u64).is_break() {
            return Err(OpError::Stopped);
        }
        self.with(|state| {
            let keeps_streams = state.drives[&state.nodes[&copy].drive].volume.keeps_streams;
            let copy = state.nodes.get_mut(&copy).unwrap();
            copy.target.clone_from(&original.target);
            copy.modified = original.modified;
            copy.has_streams = original.has_streams && keeps_streams;
        });
        self.call("copy end", from)?;
        copied.copy_facts = self.with(|state| state.facts(copy));
        Ok(Box::new(copied))
    }

    fn copy_in_place(&self, from: &Path, to: &Path) -> Outcome<Option<Facts>> {
        self.call("copy_in_place", from)?;
        let made = self.with(|state| {
            let source = state.find(from)?;
            let original = state.nodes[&source].clone();
            if !state.copies_in_place || original.kind != Kind::File || original.has_streams {
                return Ok(None);
            }
            let (parent, name) = state.parent_of(to)?;
            let name = name.unwrap();
            state.is_free(parent, &name)?;
            let drive = state.nodes[&parent].drive.clone();
            let copy = state.new_node(parent, &name, original.kind, &drive);
            state.unfinished.push(copy);
            Ok(Some((copy, original)))
        })?;
        let Some((copy, original)) = made else {
            return Ok(None);
        };
        // The copy goes away by itself, also when the program ends here.
        let finished = self.call("copy_in_place end", from);
        self.with(|state| {
            state.unfinished.retain(|node| *node != copy);
            if let Err(error) = finished {
                state.nodes.remove(&copy);
                return Err(error);
            }
            let node = state.nodes.get_mut(&copy).ok_or(OpError::NotFound)?;
            node.content = original.content;
            node.modified = original.modified;
            Ok(Some(state.facts(copy)))
        })
    }

    fn make_folder(&self, path: &Path) -> Outcome<()> {
        self.call("make_folder", path)?;
        self.with(|state| {
            let (parent, name) = state.parent_of(path)?;
            let name = name.unwrap();
            state.is_free(parent, &name)?;
            let drive = state.nodes[&parent].drive.clone();
            state.new_node(parent, &name, Kind::Folder, &drive);
            Ok(())
        })
    }

    fn finish_folder(&self, from: &Path, to: &Path) -> Outcome<()> {
        self.call("finish_folder", to)?;
        self.with(|state| {
            let modified = state.nodes[&state.find(from)?].modified;
            let to = state.find(to)?;
            state.nodes.get_mut(&to).unwrap().modified = modified;
            Ok(())
        })
    }

    fn rename(&self, from: &Path, expected: &Facts, to: &Path, there: IfThere) -> Outcome<()> {
        self.call("rename", to)?;
        self.with(|state| {
            let node = state.find(from)?;
            if !expected.is_still(&state.facts(node)) {
                return Err(OpError::Changed);
            }
            state.rename(node, to, there)
        })
    }

    fn remove(&self, path: &Path, expected: &Facts) -> Outcome<()> {
        self.call("remove", path)?;
        self.with(|state| {
            let node = state.find(path)?;
            if !expected.is_still(&state.facts(node)) {
                return Err(OpError::Changed);
            }
            state.remove(node)
        })
    }
}

struct FakeCopied {
    disk: FakeDisk,
    path: PathBuf,
    source: u128,
    copy: u128,
    source_facts: Facts,
    copy_facts: Facts,
}

impl FakeCopied {
    fn release(&self) {
        self.disk.with(|state| {
            let at = state.locked.iter().position(|id| *id == self.source);
            if let Some(at) = at {
                state.locked.remove(at);
            }
        });
    }
}

impl Copied for FakeCopied {
    fn source(&self) -> &Facts {
        &self.source_facts
    }

    fn written(&self) -> &Facts {
        &self.copy_facts
    }

    fn flush(&mut self) -> Outcome<()> {
        self.disk.call("flush", &self.path)
    }

    fn rename(&self, to: &Path, there: IfThere) -> Outcome<()> {
        self.disk.call("rename", to)?;
        self.disk.with(|state| state.rename(self.copy, to, there))
    }

    fn remove_source(self: Box<Self>) -> Outcome<()> {
        self.disk.call("remove_source", &self.path)?;
        self.release();
        self.disk.with(|state| state.remove(self.source))
    }
}

impl Drop for FakeCopied {
    fn drop(&mut self) {
        self.release();
    }
}

impl RecycleBin for FakeDisk {
    fn recycle(
        &self,
        items: &[PathBuf],
        stop: &Stop,
        on: &mut dyn FnMut(usize, Recycled),
    ) -> Outcome<()> {
        for (ix, item) in items.iter().enumerate() {
            if stop.is_stopped() {
                return Err(OpError::Stopped);
            }
            if let Err(error) = self.call("recycle", item) {
                on(ix, Recycled::Failed(error));
                continue;
            }
            let became = self.with(|state| {
                let node = match state.find(item) {
                    Ok(node) => node,
                    Err(error) => return Recycled::Failed(error),
                };
                if !state.drives[&state.nodes[&node].drive].has_bin {
                    return Recycled::WouldErase;
                }
                state.remove_all(node);
                state.recycled.push(item.clone());
                Recycled::Done
            });
            on(ix, became);
        }
        Ok(())
    }
}
