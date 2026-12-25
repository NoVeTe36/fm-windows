use std::collections::HashMap;
use std::path::{Component, PathBuf, Prefix};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;

use async_channel::{Receiver, Sender};
use fm_core::{DriveKind, Entry, Location};

/// What decides the icon of an entry. Entries with equal keys share an icon.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum IconKey {
    Folder,
    Drive(DriveKind),
    /// This computer, above all drives.
    Computer,
    /// All other computers.
    Network,
    /// A picture that belongs to Windows, such as the one of the folder for downloads: a file
    /// and which icon in it.
    Resource {
        file: PathBuf,
        index: i32,
    },
    /// Files with this extension, in lower case. Asking for it touches no file.
    Kind(Vec<u16>),
    /// The icon inside this file, which has to be read. Once the file changes, its old icon,
    /// or that it had none yet, no longer counts.
    Own {
        path: PathBuf,
        modified: i64,
        size: u64,
    },
}

/// An icon as rows of pixels from the top, each blue, green, red and opacity.
///
/// The colors are not multiplied by the opacity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconPixels {
    /// Width and height.
    pub size: u32,
    pub bgra: Vec<u8>,
}

/// Knows the icons of the system.
pub trait IconSource: Send + Sync {
    /// The icon for `key`, `size` pixels wide and high, or nothing if there is none.
    ///
    /// May wait for a disk, so not on the thread that draws the window.
    fn icon(&self, key: &IconKey, size: u32) -> Option<IconPixels>;
}

/// The longest extension that gets an icon. Longer ones are parts of names.
const LONGEST_EXTENSION: usize = 32;

/// The key for the icon of an entry of `at`.
pub fn icon_key(at: &Location, entry: &Entry<'_>) -> IconKey {
    if let Some(drive) = entry.drive() {
        return IconKey::Drive(drive);
    }
    if entry.is_folder() {
        return IconKey::Folder;
    }
    let kind = kind(entry.extension());
    let has_own = [&b"exe"[..], b"ico"].iter().any(|own| {
        kind.iter()
            .copied()
            .eq(own.iter().map(|&letter| u16::from(letter)))
    });
    // Reading a file kept online would download it, and a link can lead anywhere.
    if has_own
        && !entry.is_link()
        && !entry.is_cloud_only()
        && is_on_a_drive(at)
        && let Location::Folder(path) = at.child(entry.name())
    {
        return IconKey::Own {
            path,
            modified: entry.modified(),
            size: entry.size(),
        };
    }
    IconKey::Kind(kind)
}

impl IconKey {
    /// The icon to show while this one is not known, or when it does not exist.
    pub fn general(&self) -> Option<Self> {
        let Self::Own { path, .. } = self else {
            return None;
        };
        let extension = path.extension().unwrap_or_default().to_string_lossy();
        let extension: Vec<u16> = extension.encode_utf16().collect();
        Some(Self::Kind(kind(&extension)))
    }
}

fn kind(extension: &[u16]) -> Vec<u16> {
    if extension.len() > LONGEST_EXTENSION {
        return Vec::new();
    }
    let extension = String::from_utf16_lossy(extension).to_lowercase();
    extension.encode_utf16().collect()
}

fn is_on_a_drive(at: &Location) -> bool {
    let prefix = at.path().and_then(|path| path.components().next());
    matches!(prefix, Some(Component::Prefix(prefix))
        if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
}

/// An icon that was asked for. Without pixels, there is none.
pub type LoadedIcon = (IconKey, u32, Option<IconPixels>);

/// Loads the icons for the rows on screen on two threads of its own: one for icons inside
/// files, which can be slow, and one for all others.
pub struct IconLoader {
    pub loaded: Receiver<LoadedIcon>,
    wishes: Arc<Wishes>,
}

impl Drop for IconLoader {
    fn drop(&mut self) {
        self.wishes.lock().is_over = true;
        self.wishes.changed.notify_all();
    }
}

impl IconLoader {
    pub fn new(source: Arc<dyn IconSource>) -> Self {
        let (sender, loaded) = async_channel::unbounded();
        let wishes = Arc::new(Wishes::default());
        for reads_files in [false, true] {
            let (wishes, source, sender) = (
                Arc::clone(&wishes),
                Arc::clone(&source),
                Sender::clone(&sender),
            );
            // Without the thread the rows keep their simple symbols.
            let _ = thread::Builder::new()
                .name("load icons".to_owned())
                .spawn(move || {
                    while let Some((key, size)) = wishes.next(reads_files) {
                        let icon = source.icon(&key, size);
                        if sender.send_blocking((key, size, icon)).is_err() {
                            return;
                        }
                    }
                });
        }
        Self { loaded, wishes }
    }

    /// Replaces what list `who` wants. What it wanted before and no longer does is not
    /// loaded, unless that has begun.
    pub fn want(&self, who: u64, keys: Vec<IconKey>, size: u32) {
        let mut wishes = self.wishes.lock();
        let before = if keys.is_empty() {
            wishes.wanted.remove(&who)
        } else {
            wishes.wanted.insert(who, (keys, size))
        };
        drop(wishes);
        drop(before);
        self.wishes.changed.notify_all();
    }

    /// Says that a loaded icon arrived, so that it can be asked for again one day.
    pub fn took(&self, key: &IconKey, size: u32) {
        let mut wishes = self.wishes.lock();
        for (keys, for_size) in wishes.wanted.values_mut() {
            if *for_size == size {
                keys.retain(|wanted| wanted != key);
            }
        }
        wishes
            .begun
            .retain(|(begun, for_size)| begun != key || *for_size != size);
    }
}

#[derive(Default)]
struct Wishes {
    state: Mutex<Wanted>,
    changed: Condvar,
}

#[derive(Default)]
struct Wanted {
    /// For each list the icons it lacks, in the order of its rows.
    wanted: HashMap<u64, (Vec<IconKey>, u32)>,
    /// Being loaded, or loaded and on the way.
    begun: Vec<(IconKey, u32)>,
    is_over: bool,
}

impl Wishes {
    fn lock(&self) -> std::sync::MutexGuard<'_, Wanted> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for an icon to load. Returns nothing at the end.
    fn next(&self, reads_files: bool) -> Option<(IconKey, u32)> {
        let mut state = self.lock();
        loop {
            if state.is_over {
                return None;
            }
            if let Some(next) = state.next(reads_files) {
                state.begun.push(next.clone());
                return Some(next);
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Wanted {
    fn next(&self, reads_files: bool) -> Option<(IconKey, u32)> {
        self.wanted.values().find_map(|(keys, size)| {
            let key = keys.iter().find(|key| {
                matches!(key, IconKey::Own { .. }) == reads_files
                    && !self
                        .begun
                        .iter()
                        .any(|(begun, for_size)| begun == *key && for_size == size)
            })?;
            Some((key.clone(), *size))
        })
    }
}
