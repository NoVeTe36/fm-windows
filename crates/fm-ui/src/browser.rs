use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_channel::Receiver;
use fm_core::{
    Collation, Entry, Filter, Found, History, Location, Pick, Selection, Sort, SortBy, Visible,
    is_archive, sorted_found, visible, without_nested,
};
use fm_engine::ops::{Jobs, OpError};
use fm_engine::{
    Behind, ClipError, DateText, Event, FileClipboard, FindEvent, FindSummary, Finder, Following,
    IconSource, ListError, Lister, OpenError, Opener, PlaceSource, PreviewSource, Search, Signal,
    SoundOutput, Tool, ToolError, Tools, Watcher,
};
use gpui::{AppContext, Context, EventEmitter, Task};

/// What the window needs from the system.
#[derive(Clone)]
pub struct Services {
    pub lister: Lister,
    pub finder: Finder,
    pub watcher: Watcher,
    pub names: Arc<dyn Collation>,
    pub opener: Arc<dyn Opener>,
    pub dates: Arc<dyn DateText>,
    pub icons: Arc<dyn IconSource>,
    pub jobs: Jobs,
    pub clipboard: Arc<dyn FileClipboard>,
    pub places: Arc<dyn PlaceSource>,
    pub previews: Arc<dyn PreviewSource>,
    pub sounds: Arc<dyn SoundOutput>,
    pub tools: Arc<dyn Tools>,
}

/// How long a read waits for the watch. Only when the watch is ready first can no change
/// fall between the two, but a list must not wait for that.
const WATCH_FIRST: Duration = Duration::from_millis(200);

/// A name and the folder it is in, if it is in one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    folder: Option<PathBuf>,
    name: Vec<u16>,
}

/// See [`Browser::subject`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subject {
    location: Location,
    picks: u64,
    arrivals: u64,
    chosen: usize,
    focused: Option<Row>,
}

/// How long new files may take to show up in the list and still be chosen there.
const ARRIVAL: Duration = Duration::from_secs(5);

/// How far reading the current location has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Loading,
    /// The drive or server has not answered for a while.
    Slow,
    Ready,
    /// Entries read before the failure are still shown.
    Failed(ListError),
    /// The shown entries are from before the connection was lost.
    Outdated(ListError),
}

/// Something that went wrong without changing the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    NotAPath,
    CannotOpen {
        name: String,
        error: OpenError,
    },
    NoOtherPane,
    /// The list of drives takes no files.
    NoFolder,
    /// What was found is in many folders, so nothing can be put there.
    InResults,
    /// All drives together are not searched.
    NoSearchHere,
    NothingToPaste,
    CannotUse {
        tool: Tool,
        error: ToolError,
    },
    Clipboard(ClipError),
    /// It was to get another name.
    Gone {
        name: String,
    },
    /// The field for the name is closed already.
    NotNamed {
        name: String,
        error: OpError,
    },
}

/// What the parts of the window around the list need to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserEvent {
    /// Another location is shown.
    Moved,
    /// The selected row should be brought into view.
    Reveal,
    /// The same location was read again; rows may have moved.
    Refreshed,
    /// The person wants to go from what was found to another place, if that is given to the
    /// thing with this name there, and else back to the folder.
    Leave(Option<(Location, Option<Vec<u16>>)>),
}

/// How far a search is, or what it left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Searched {
    /// Folders looked through so far.
    pub folders: u64,
    pub left_out: FindSummary,
}

/// What reading a folder or searching in it brings.
enum Step {
    Rows(Found),
    Progress(u64),
    Slow,
    Done(FindSummary),
    Failed(ListError),
}

/// One list: where it is, what it shows, and what is chosen.
///
/// Sorting and filtering run in the background and replace the shown rows in one step.
pub struct Browser {
    services: Services,
    history: History,
    /// What the names below the location are to match, when this shows what a search found.
    search: Option<Filter>,
    searched: Searched,
    shown: Rows,
    /// The keyboard is at the row with the name that `history` remembers.
    selection: Selection,
    /// The folder of the row where the keyboard is, since many can hold the same name.
    focused_in: Option<PathBuf>,
    /// The row of that name, once it turns up, is also chosen.
    chooses_found: bool,
    /// Where the keyboard was, if that row disappeared by itself.
    gone_from: Option<usize>,
    /// Names that are to be chosen when they show up, until then.
    awaited: Option<Awaited>,
    /// How often the person chose something here.
    picks: u64,
    /// How often new files were chosen by themselves.
    arrivals: u64,
    sort: Sort,
    filter: Filter,
    show_hidden: bool,
    notice: Option<Notice>,

    /// Whether anyone sees the list. Without that, nobody follows its changes.
    is_visible: bool,
    following: Option<(Following, Task<()>)>,
    /// A read that waits for the watch, at most until this ends.
    starting: Option<Task<()>>,
    /// Replaced, and so cancelled, by the next location.
    reading: Option<Task<()>>,
    /// The read is a look at what changed, which nobody asked for. The old status stays until
    /// it is over, and also the old rows when it fails.
    is_quiet: bool,
    /// How reading ended, once it did.
    outcome: Option<Result<(), ListError>>,
    /// Something changed since the current read began.
    is_stale: bool,
    /// When the current read began, until its rows are shown.
    began: Option<Instant>,
    /// A folder that takes long to read gets a rest before it is read again unasked.
    rests_until: Instant,
    resting: Option<Task<()>>,
    is_slow: bool,
    /// Read, but not yet among the shown rows.
    waiting: Vec<Arc<Found>>,
    /// The shown rows are from before a refresh, and the next ones replace them.
    is_outdated: bool,
    /// On the way up from a folder that is gone: skip parents that are gone as well.
    is_climbing: bool,

    arranging: Option<Arranging>,
    /// The sort order or the filter changed since the last arrangement began.
    is_dirty: bool,
}

/// Rows in the order shown, with what is needed to add more or to filter again.
#[derive(Clone, Default)]
struct Rows {
    table: Arc<Found>,
    /// All rows of the table, ordered by `sort`.
    sorted: Arc<Vec<u32>>,
    sort: Sort,
    visible: Arc<Visible>,
}

/// Files that will show up soon.
struct Awaited {
    folder: PathBuf,
    names: HashSet<Vec<u16>>,
    until: Instant,
    /// None of them is there yet, so what was chosen before still is.
    is_first: bool,
}

/// A running arrangement, which stops when dropped.
struct Arranging {
    is_cancelled: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Arranging {
    fn drop(&mut self) {
        self.is_cancelled.store(true, Ordering::Relaxed);
    }
}

impl EventEmitter<BrowserEvent> for Browser {}

impl Browser {
    pub fn new(services: Services, start: Location, cx: &mut Context<Self>) -> Self {
        Self::start(services, start, None, false, cx)
    }

    /// A list of everything below `root` with a name that matches.
    pub fn search(
        services: Services,
        root: Location,
        text: &str,
        shows_hidden: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::start(services, root, Some(Filter::new(text)), shows_hidden, cx)
    }

    fn start(
        services: Services,
        start: Location,
        search: Option<Filter>,
        show_hidden: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let now = cx.background_executor().now();
        let mut browser = Self {
            services,
            history: History::new(start),
            search,
            searched: Searched::default(),
            shown: Rows::default(),
            selection: Selection::default(),
            focused_in: None,
            chooses_found: true,
            gone_from: None,
            awaited: None,
            picks: 0,
            arrivals: 0,
            sort: Sort::default(),
            filter: Filter::default(),
            show_hidden,
            notice: None,
            is_visible: true,
            following: None,
            starting: None,
            reading: None,
            is_quiet: false,
            outcome: None,
            is_stale: false,
            began: None,
            rests_until: now,
            resting: None,
            is_slow: false,
            waiting: Vec::new(),
            is_outdated: false,
            is_climbing: false,
            arranging: None,
            is_dirty: false,
        };
        browser.follow_and_read(false, cx);
        browser
    }

    pub fn location(&self) -> &Location {
        &self.history.current().location
    }

    pub fn status(&self) -> Status {
        let is_complete = self.waiting.is_empty() && !self.is_outdated;
        match self.outcome {
            Some(Err(error)) if self.is_quiet && self.total() > 0 => Status::Outdated(error),
            Some(Err(error)) => Status::Failed(error),
            Some(Ok(())) if self.is_quiet || is_complete => Status::Ready,
            None if self.is_slow => Status::Slow,
            _ => Status::Loading,
        }
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// How many rows are shown.
    pub fn len(&self) -> usize {
        self.shown.visible.order.len()
    }

    /// How many entries the location has, shown or not.
    pub fn total(&self) -> usize {
        self.shown.table.table().len()
    }

    /// How many entries are left out for being hidden.
    pub fn hidden(&self) -> usize {
        self.shown.visible.hidden
    }

    pub fn entry(&self, position: usize) -> Option<Entry<'_>> {
        let ix = *self.shown.visible.order.get(position)?;
        self.shown.table.table().get(ix)
    }

    /// Where the entry is: the location, or for what was found, a folder somewhere below it.
    pub fn place_of(&self, position: usize) -> Option<Location> {
        let ix = *self.shown.visible.order.get(position)?;
        let folder = self.shown.table.folder(ix).map(Path::to_owned);
        Some(folder.map_or(Location::Drives, Location::Folder))
    }

    fn folder_of(&self, position: usize) -> Option<&Path> {
        let ix = *self.shown.visible.order.get(position)?;
        self.shown.table.folder(ix)
    }

    /// What tells the entry from all others, now and after the list changed.
    pub fn row(&self, position: usize) -> Option<Row> {
        Some(Row {
            folder: self.folder_of(position).map(Path::to_owned),
            name: self.entry(position)?.name().to_vec(),
        })
    }

    pub fn position_of(&self, row: &Row) -> Option<usize> {
        (0..self.len()).find(|&position| {
            self.entry(position)
                .is_some_and(|entry| entry.name() == row.name)
                && self.folder_of(position) == row.folder.as_deref()
        })
    }

    /// What the entry stands for.
    pub fn target_of(&self, position: usize) -> Option<Location> {
        let name = self.entry(position)?.name();
        Some(self.place_of(position)?.child(name))
    }

    /// The folder of something that was found, as seen from where the search began.
    pub fn found_in(&self, position: usize) -> Option<String> {
        let ix = *self.shown.visible.order.get(position)?;
        let root = self.location().path()?;
        let folder = self.shown.table.folder(ix)?;
        let below = folder.strip_prefix(root).unwrap_or(folder);
        Some(below.display().to_string())
    }

    /// Whether the folder has this name, shown or not.
    pub fn has(&self, folder: &Path, name: &[u16]) -> bool {
        let table = &self.shown.table;
        (0..).zip(table.table().iter()).any(|(ix, entry)| {
            entry.name() == name && table.folder(ix).is_some_and(|its| its == folder)
        })
    }

    /// How far the search is, if this is one.
    pub fn searched(&self) -> Option<Searched> {
        self.search.as_ref().map(|_| self.searched)
    }

    /// The folder that new files here would go to, or why there is none.
    pub fn folder_for_new(&self) -> Result<&Path, Notice> {
        if self.search.is_some() {
            return Err(Notice::InResults);
        }
        self.location().path().ok_or(Notice::NoFolder)
    }

    /// Searches for something else in the same place.
    pub fn search_for(&mut self, text: &str, cx: &mut Context<Self>) {
        let wanted = Filter::new(text);
        if self.search.as_ref() == Some(&wanted) {
            return;
        }
        self.search = Some(wanted);
        self.start_over(cx);
    }

    /// Looks whether what was found is still there, after something was done to it.
    pub fn search_again(&mut self, cx: &mut Context<Self>) {
        if self.search.is_some() {
            self.look_again(cx);
        }
    }

    pub fn date(&self, modified: i64) -> String {
        self.services.dates.date(modified)
    }

    /// The row the keyboard is at, chosen or not.
    pub fn focused(&self) -> Option<usize> {
        self.selection.focus()
    }

    pub fn is_chosen(&self, position: usize) -> bool {
        self.selection.contains(position)
    }

    pub fn has_chosen(&self) -> bool {
        !self.selection.is_empty()
    }

    /// How many rows are chosen, and their size unless there is a folder among them.
    pub fn chosen_total(&self) -> (usize, Option<u64>) {
        let size = self
            .selection
            .positions()
            .filter_map(|position| self.entry(position))
            .try_fold(0u64, |sum, entry| {
                (!entry.is_folder()).then(|| sum.saturating_add(entry.size()))
            });
        (self.selection.len(), size)
    }

    /// The paths of the chosen rows, which are all on screen or a scroll away. Empty in the
    /// list of drives, where there is nothing to copy or delete.
    ///
    /// What is inside a chosen folder goes with it and is left out.
    pub fn chosen(&self) -> Vec<PathBuf> {
        if *self.location() == Location::Drives {
            return Vec::new();
        }
        let paths = self.chosen_rows();
        if self.search.is_some() {
            without_nested(paths)
        } else {
            paths
        }
    }

    /// The path of every chosen row, or of the folder when none is.
    pub fn paths_to_copy(&self) -> Vec<PathBuf> {
        if self.has_chosen() {
            return self.chosen_rows();
        }
        self.location()
            .path()
            .map(Path::to_owned)
            .into_iter()
            .collect()
    }

    fn chosen_rows(&self) -> Vec<PathBuf> {
        let path = |position| match self.target_of(position)? {
            Location::Folder(path) => Some(path),
            Location::Drives => None,
        };
        self.selection.positions().filter_map(path).collect()
    }

    /// Whether the tool can do anything here.
    pub fn can_use(&self, tool: Tool) -> bool {
        match tool {
            // Asked for each frame of a menu, so without the paths of all that is chosen.
            Tool::Pack(_) => self.has_files_chosen() && self.search.is_none(),
            Tool::MoreOptions => self.has_files_chosen(),
            Tool::Properties if self.has_files_chosen() => true,
            _ => !self.items_for(tool).is_empty(),
        }
    }

    /// What another program would get: what is chosen, or the folder when nothing is. Empty
    /// when the tool can do nothing here.
    pub fn items_for(&self, tool: Tool) -> Vec<PathBuf> {
        let only = self.only_chosen().and_then(|position| {
            let path = self.target_of(position)?.path()?.to_owned();
            Some((path, self.entry(position)?))
        });
        let here = || self.location().path().map(Path::to_owned);
        let is_in_drives = *self.location() == Location::Drives;
        let one = match tool {
            Tool::Properties if !self.has_chosen() => here(),
            // A drive has properties too.
            Tool::Properties if is_in_drives => only.map(|(path, _)| path),
            Tool::Properties | Tool::MoreOptions => return self.chosen(),
            Tool::Terminal => match only {
                Some((path, entry)) if entry.is_folder() => Some(path),
                Some((path, _)) => path.parent().map(Path::to_owned),
                None => here(),
            },
            Tool::OpenWith => only
                .filter(|(_, entry)| !entry.is_folder())
                .map(|(path, _)| path),
            Tool::Unpack(_) => only
                .filter(|(_, entry)| !entry.is_folder() && is_archive(entry.name()))
                .map(|(path, _)| path),
            // What was found is in many folders, so there is no place for the archive.
            Tool::Pack(_) if self.search.is_some() => None,
            Tool::Pack(_) => return self.chosen(),
        };
        one.into_iter().collect()
    }

    pub fn sort(&self) -> Sort {
        self.sort
    }

    pub fn is_filtered(&self) -> bool {
        !self.filter.is_empty()
    }

    pub fn shows_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn can_go_back(&self) -> bool {
        self.search.is_some() || self.history.can_go_back()
    }

    pub fn can_go_forward(&self) -> bool {
        self.history.can_go_forward()
    }

    /// Shows another location. For the current one, this is a refresh.
    pub fn go(&mut self, to: Location, cx: &mut Context<Self>) {
        if self.search.is_some() {
            cx.emit(BrowserEvent::Leave(Some((to, None))));
            return;
        }
        if to == *self.location() {
            self.refresh(cx);
            return;
        }
        self.history.visit(to);
        self.moved(cx);
    }

    /// Shows the thing with this name in its folder.
    pub fn go_to_file(&mut self, folder: Location, name: Vec<u16>, cx: &mut Context<Self>) {
        if folder == *self.location() {
            if let Location::Folder(folder) = folder {
                self.choose_names(folder, HashSet::from([name]), cx);
            }
            return;
        }
        self.history.visit(folder);
        self.history.select(Some(name));
        self.moved(cx);
    }

    /// Goes from something that was found to the folder it is in.
    pub fn open_place(&mut self, cx: &mut Context<Self>) {
        if self.search.is_none() {
            return;
        }
        let Some(position) = self.focused() else {
            return;
        };
        let name = self.entry(position).map(|entry| entry.name().to_vec());
        if let Some(place) = self.place_of(position) {
            cx.emit(BrowserEvent::Leave(Some((place, name))));
        }
    }

    /// Goes to a typed path. Returns whether it is one.
    pub fn go_to_text(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        match Location::parse(OsStr::new(text)) {
            Ok(to) => {
                self.go(to, cx);
                true
            }
            Err(_) => {
                self.notice = Some(Notice::NotAPath);
                cx.notify();
                false
            }
        }
    }

    pub fn back(&mut self, cx: &mut Context<Self>) {
        if self.search.is_some() {
            cx.emit(BrowserEvent::Leave(None));
            return;
        }
        if self.history.back().is_some() {
            self.moved(cx);
        }
    }

    pub fn forward(&mut self, cx: &mut Context<Self>) {
        if self.history.forward().is_some() {
            self.moved(cx);
        }
    }

    /// Goes to the parent and selects the folder one came from.
    ///
    /// From a folder that could not be read, goes on to the nearest parent that exists.
    pub fn up(&mut self, cx: &mut Context<Self>) {
        let Some(parent) = self.location().parent() else {
            return;
        };
        if self.search.is_some() {
            self.go(parent, cx);
            return;
        }
        let is_climbing = matches!(self.outcome, Some(Err(_)));
        let name = self.location().name();
        self.history.visit(parent);
        self.history.select(Some(name));
        self.moved(cx);
        self.is_climbing = is_climbing;
    }

    /// Reads the current location again and keeps the old rows until that is done.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        // Also watches anew, in case another folder has the name by now.
        self.follow_and_read(false, cx);
        self.is_outdated = true;
        self.arrange(cx);
        cx.notify();
    }

    /// Follows changes only while the list can be seen. A list that comes back into sight is
    /// read again, and shows its old rows until then.
    pub fn set_visible(&mut self, is_visible: bool, cx: &mut Context<Self>) {
        if is_visible == self.is_visible {
            return;
        }
        self.is_visible = is_visible;
        if !is_visible {
            self.following = None;
            self.resting = None;
            if self.starting.take().is_some() {
                self.read(cx);
            }
        } else if self.search.is_some() {
            // What was found stays until the person asks again.
        } else if self.is_busy() {
            // The watch says when it is ready, and that leads to another read.
            self.follow(cx);
        } else {
            self.follow_and_read(true, cx);
        }
    }

    /// Opens the folder the keyboard is at here, or the file with its application.
    pub fn open_focused(&mut self, cx: &mut Context<Self>) {
        let position = self.focused();
        let (Some(entry), Some(target)) = (
            position.and_then(|position| self.entry(position)),
            position.and_then(|position| self.target_of(position)),
        ) else {
            return;
        };
        if entry.is_folder() {
            self.go(target, cx);
            return;
        }
        let Location::Folder(path) = target else {
            return;
        };
        let name = entry.display_name();
        let is_link = entry.is_link();
        self.notice = None;
        cx.notify();
        let opener = Arc::clone(&self.services.opener);
        let link = Location::Folder(path.clone());
        let opened = cx.background_spawn(async move {
            // Windows says of a link from Linux only that it is one.
            let file = match is_link.then(|| opener.follow(&path)).transpose()? {
                Some(Behind::Folder(folder)) => return Ok(Some(folder)),
                Some(Behind::File(file)) => file,
                None => path,
            };
            opener.open(&file).map(|()| None)
        });
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            // Fails only when the window is gone.
            let _ = this.update(cx, |this, cx| match opened {
                Ok(None) => {}
                Ok(Some(folder)) => {
                    // Whoever went on in the meantime is not taken away from there.
                    let focused = this.focused();
                    if focused.and_then(|position| this.target_of(position)) == Some(link) {
                        this.go(Location::Folder(folder), cx);
                    }
                }
                Err(error) => {
                    this.notice = Some(Notice::CannotOpen { name, error });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Chooses a row and nothing else; past the end means the last one.
    pub fn select(&mut self, position: usize, cx: &mut Context<Self>) {
        self.pick(position, Pick::Only, cx);
    }

    /// Goes to a row, and changes what is chosen as `how` says.
    pub fn pick(&mut self, position: usize, how: Pick, cx: &mut Context<Self>) {
        let position = position.min(self.len().saturating_sub(1));
        let Some(entry) = self.entry(position) else {
            return;
        };
        let name = entry.name().to_vec();
        self.history.select(Some(name));
        self.selection.pick(position, how);
        self.remember_folder();
        self.picked();
        self.gone_from = None;
        self.notice = None;
        cx.emit(BrowserEvent::Reveal);
        cx.notify();
    }

    fn remember_folder(&mut self) {
        let focused = self
            .search
            .as_ref()
            .and_then(|_| self.place_of(self.focused()?));
        self.focused_in = focused.and_then(|place| place.path().map(Path::to_owned));
    }

    pub fn choose_all(&mut self, cx: &mut Context<Self>) {
        self.selection.choose_all(self.len());
        self.picked();
        self.notice = None;
        cx.notify();
    }

    pub fn choose_none(&mut self, cx: &mut Context<Self>) {
        self.selection.choose_all(0);
        self.picked();
        cx.notify();
    }

    /// Whether files or folders are chosen, which drives are not.
    pub fn has_files_chosen(&self) -> bool {
        self.has_chosen() && *self.location() != Location::Drives
    }

    /// The row the keyboard is at, if that is chosen and no other.
    pub fn only_chosen(&self) -> Option<usize> {
        let is_only = self.selection.is_only_focus();
        self.focused().filter(|_| is_only)
    }

    /// What a command would now be about. As long as this stays the same, it means the same
    /// files.
    pub fn subject(&self) -> Subject {
        Subject {
            location: self.location().clone(),
            picks: self.picks,
            arrivals: self.arrivals,
            chosen: self.selection.len(),
            focused: self.focused().and_then(|position| self.row(position)),
        }
    }

    /// The person chose, so nothing else is to be chosen for them.
    fn picked(&mut self) {
        self.chooses_found = false;
        self.awaited = None;
        self.picks += 1;
    }

    /// Changes whenever the person chooses something else here.
    pub fn picks(&self) -> u64 {
        self.picks
    }

    /// Chooses these names in `folder` instead of what is chosen now, some perhaps only once
    /// they show up.
    pub fn choose_names(
        &mut self,
        folder: PathBuf,
        names: HashSet<Vec<u16>>,
        cx: &mut Context<Self>,
    ) {
        if names.is_empty() {
            return;
        }
        self.awaited = Some(Awaited {
            folder,
            names,
            until: cx.background_executor().now() + ARRIVAL,
            is_first: true,
        });
        self.choose_awaited(cx);
        cx.notify();
    }

    fn choose_awaited(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let awaited = self.awaited.take();
        let Some(mut awaited) = awaited.filter(|awaited| now < awaited.until) else {
            return;
        };
        let found: Vec<_> = (0..self.len())
            .filter(|&position| {
                // Results can have the same name in many folders.
                self.folder_of(position) == Some(&awaited.folder)
                    && self
                        .entry(position)
                        .is_some_and(|entry| awaited.names.remove(entry.name()))
            })
            .collect();
        if !found.is_empty() {
            if awaited.is_first {
                self.selection = Selection::default();
                self.chooses_found = false;
                self.gone_from = None;
            }
            self.selection.add(&found);
            self.arrivals += 1;
            if std::mem::take(&mut awaited.is_first) {
                let first = self.focused().and_then(|position| self.entry(position));
                let first = first.map(|entry| entry.name().to_vec());
                self.history.select(first);
                self.remember_folder();
                cx.emit(BrowserEvent::Reveal);
            }
        }
        if !awaited.names.is_empty() {
            self.awaited = Some(awaited);
        }
    }

    /// Moves by some rows; from nowhere, goes to the first one. When the row the keyboard was
    /// at disappeared, the next one is already in its place.
    pub fn move_by(&mut self, rows: isize, how: Pick, cx: &mut Context<Self>) {
        let position = match (self.focused(), self.gone_from) {
            (Some(position), _) => position.saturating_add_signed(rows),
            (None, Some(gone)) => gone.saturating_add_signed(rows - isize::from(rows > 0)),
            (None, None) => 0,
        };
        self.pick(position, how, cx);
    }

    pub fn show_notice(&mut self, notice: Notice, cx: &mut Context<Self>) {
        self.notice = Some(notice);
        cx.notify();
    }

    pub fn clear_notice(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        cx.notify();
    }

    /// Selects a name that starts with `typed`, starting over at the end. The selected row
    /// comes first, or last when the next name is wanted.
    pub fn jump_to(&mut self, typed: &str, is_next: bool, cx: &mut Context<Self>) {
        let len = self.len();
        let start = self
            .focused()
            .map(|position| position + usize::from(is_next))
            .or(self.gone_from)
            .unwrap_or(0)
            .min(len);
        let typed = Filter::new(typed);
        let found = (start..len).chain(0..start).find(|&position| {
            self.entry(position)
                .is_some_and(|entry| typed.starts(entry.name()))
        });
        if let Some(position) = found {
            self.select(position, cx);
        }
    }

    /// Sorts by a column, or turns the order around when it already is.
    pub fn sort_by(&mut self, by: SortBy, cx: &mut Context<Self>) {
        let descending = if by == self.sort.by {
            !self.sort.descending
        } else {
            // The newest and the largest are what people look for.
            matches!(by, SortBy::Modified | SortBy::Size)
        };
        self.set_sort(Sort { by, descending }, cx);
    }

    pub fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        if sort != self.sort {
            self.sort = sort;
            self.rearrange(cx);
        }
    }

    pub fn set_filter(&mut self, text: &str, cx: &mut Context<Self>) {
        let filter = Filter::new(text);
        if filter != self.filter {
            self.filter = filter;
            self.rearrange(cx);
        }
    }

    pub fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.show_hidden = !self.show_hidden;
        if self.search.is_some() {
            // What is in hidden folders was not looked for.
            self.refresh(cx);
            return;
        }
        self.rearrange(cx);
    }

    /// Starts over for a new current place.
    fn moved(&mut self, cx: &mut Context<Self>) {
        self.start_over(cx);
        cx.emit(BrowserEvent::Moved);
    }

    fn start_over(&mut self, cx: &mut Context<Self>) {
        self.shown = Rows::default();
        self.selection = Selection::default();
        self.gone_from = None;
        self.picked();
        self.chooses_found = true;
        self.filter = Filter::default();
        self.notice = None;
        self.follow_and_read(false, cx);
        cx.notify();
    }

    /// Ends all work at once. The window may hold on to this for another frame, and a server
    /// that does not answer should not be asked for that long.
    pub fn close(&mut self) {
        self.is_visible = false;
        self.following = None;
        self.prepare(true);
    }

    /// Gives back the memory of a list that nobody sees. It is read again when it is shown.
    ///
    /// Returns whether it could: what is still under way is needed, and so are several chosen
    /// rows, of which only one would be found again.
    pub fn forget_rows(&mut self) -> bool {
        if self.search.is_some() || self.is_visible || self.is_busy() || self.selection.len() > 1 {
            return false;
        }
        self.shown = Rows::default();
        self.chooses_found = self.selection.is_only_focus();
        self.selection = Selection::default();
        self.outcome = None;
        self.is_slow = false;
        true
    }

    /// Reads as soon as changes are noticed, so that none is missed in between.
    fn follow_and_read(&mut self, is_quiet: bool, cx: &mut Context<Self>) {
        self.prepare(is_quiet);
        // A new place has no old rows to keep.
        self.is_outdated = is_quiet;
        if !self.is_visible || self.search.is_some() {
            self.read(cx);
            return;
        }
        // Gives back the place among the watches before asking for another.
        self.following = None;
        self.follow(cx);
        let patience = cx.background_executor().timer(WATCH_FIRST);
        self.starting = Some(cx.spawn(async move |this, cx| {
            patience.await;
            // Fails only when the list is gone.
            let _ = this.update(cx, |this, cx| this.read(cx));
        }));
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let following = self.services.watcher.follow(self.location().clone());
        let signals = following.signals.clone();
        let listening = cx.spawn(async move |this, cx| {
            while let Ok(signal) = signals.recv().await {
                if this.update(cx, |this, cx| this.hear(signal, cx)).is_err() {
                    return;
                }
            }
        });
        self.following = Some((following, listening));
    }

    fn hear(&mut self, signal: Signal, cx: &mut Context<Self>) {
        if self.starting.is_some() {
            self.read(cx);
            return;
        }
        match signal {
            Signal::Lost(error) => {
                self.prepare(true);
                self.fail_quietly(error);
                self.arrange(cx);
                cx.notify();
            }
            Signal::Ready | Signal::Changed | Signal::Poll => self.look_again(cx),
        }
    }

    /// Reads again without a word, now or as soon as that makes sense.
    fn look_again(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            self.is_stale = true;
            return;
        }
        if self.resting.is_some() {
            return;
        }
        let now = cx.background_executor().now();
        let rest = self.rests_until.saturating_duration_since(now);
        if rest.is_zero() {
            self.prepare(true);
            self.read(cx);
            return;
        }
        let rested = cx.background_executor().timer(rest);
        self.resting = Some(cx.spawn(async move |this, cx| {
            rested.await;
            // Fails only when the list is gone.
            let _ = this.update(cx, |this, cx| {
                this.resting = None;
                this.look_again(cx);
            });
        }));
    }

    /// Whether what was read last is not yet complete or not yet shown. Reading again now
    /// would throw that away, and in a folder that always changes nothing would ever show.
    fn is_busy(&self) -> bool {
        self.starting.is_some()
            || self.reading.is_some()
            || self.arranging.is_some()
            || !self.waiting.is_empty()
    }

    /// Stops everything about the last read. The shown rows stay until the next one is done.
    fn prepare(&mut self, is_quiet: bool) {
        self.is_quiet = is_quiet;
        if !is_quiet {
            self.outcome = None;
            self.is_slow = false;
        }
        self.is_outdated = true;
        self.is_climbing = false;
        self.starting = None;
        self.reading = None;
        self.resting = None;
        self.waiting.clear();
        // An arrangement under way stops, but its order or filter still counts.
        self.is_dirty |= self.arranging.take().is_some();
    }

    /// A look at what changed failed. What was there before may still be useful.
    fn fail_quietly(&mut self, error: ListError) {
        self.reading = None;
        self.waiting.clear();
        self.is_outdated = false;
        self.outcome = Some(Err(error));
        if matches!(error, ListError::NotFound | ListError::NotAFolder) {
            self.is_dirty |= self.arranging.take().is_some();
            self.shown = Rows::default();
            self.selection = Selection::default();
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.starting = None;
        self.is_stale = false;
        self.began = Some(cx.background_executor().now());
        self.reading = Some(match (&self.search, self.location()) {
            (Some(filter), Location::Folder(root)) => {
                let search = Search {
                    root: root.clone(),
                    filter: filter.clone(),
                    shows_hidden: self.show_hidden,
                };
                self.searched.folders = 0;
                let events = self.services.finder.start(search).events;
                Self::listen(events, cx, |event| match event {
                    FindEvent::Found(found) => Step::Rows(found),
                    FindEvent::Progress { folders, .. } => Step::Progress(folders),
                    FindEvent::Slow => Step::Slow,
                    FindEvent::Done(summary) => Step::Done(summary),
                    FindEvent::Failed(error) => Step::Failed(error),
                })
            }
            (_, at) => {
                let folder = at.path().map(Path::to_owned);
                let events = self.services.lister.open(at.clone()).events;
                Self::listen(events, cx, move |event| match event {
                    Event::Batch(batch) => Step::Rows(Found::in_folder(folder.clone(), batch)),
                    Event::Slow => Step::Slow,
                    Event::Done => Step::Done(FindSummary::default()),
                    Event::Failed(error) => Step::Failed(error),
                })
            }
        });
    }

    fn listen<E: 'static>(
        events: Receiver<E>,
        cx: &mut Context<Self>,
        step: impl Fn(E) -> Step + 'static,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                // A reader that stops without a word has crashed.
                let first = events.recv().await;
                let first = first.map_or(Step::Failed(ListError::Other { code: 0 }), &step);
                let mut steps = vec![first];
                while let Ok(event) = events.try_recv() {
                    steps.push(step(event));
                }
                let is_over = this.update(cx, |this, cx| this.take(steps, cx));
                if is_over.unwrap_or(true) {
                    return;
                }
            }
        })
    }

    /// Takes in what was read. Returns whether that was the end.
    fn take(&mut self, steps: Vec<Step>, cx: &mut Context<Self>) -> bool {
        for step in steps {
            match step {
                Step::Rows(rows) => {
                    self.is_slow = false;
                    self.waiting.push(Arc::new(rows));
                }
                Step::Progress(folders) => {
                    self.is_slow = false;
                    self.searched.folders = folders;
                }
                Step::Slow => self.is_slow = true,
                Step::Done(left_out) => {
                    self.searched.left_out = left_out;
                    self.outcome = Some(Ok(()));
                    self.reading = None;
                }
                Step::Failed(error) if self.is_quiet => self.fail_quietly(error),
                Step::Failed(error) => {
                    if self.is_climbing
                        && let Some(parent) = self.location().parent()
                    {
                        self.history.replace(parent);
                        self.moved(cx);
                        self.is_climbing = true;
                        return true;
                    }
                    self.outcome = Some(Err(error));
                    self.reading = None;
                }
            }
        }
        self.arrange(cx);
        self.settle(cx);
        cx.notify();
        self.reading.is_none()
    }

    /// Once everything read is shown, sees to what changed in the meantime.
    fn settle(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        if let Some(began) = self.began.take() {
            let now = cx.background_executor().now();
            self.rests_until = now + 2 * now.saturating_duration_since(began);
        }
        if std::mem::take(&mut self.is_stale) {
            self.look_again(cx);
        }
    }

    /// Arranges again from the start, for another order or filter.
    fn rearrange(&mut self, cx: &mut Context<Self>) {
        self.is_dirty = true;
        // What the person looks for now may be something else.
        self.awaited = None;
        self.arranging = None;
        self.arrange(cx);
        cx.notify();
    }

    /// Adds what is waiting to the shown rows and applies the order and the filter, unless
    /// that is already under way. Then it happens again at the end if needed.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        if self.arranging.is_some() {
            return;
        }
        // After a refresh, half a list instead of a whole one would be a step back.
        let takes_waiting = !self.is_outdated || self.reading.is_none() && self.starting.is_none();
        let replaces = takes_waiting && self.is_outdated;
        let batches = if takes_waiting {
            self.waiting.clone()
        } else {
            Vec::new()
        };
        if batches.is_empty() && !replaces && !self.is_dirty {
            return;
        }
        let taken = batches.len();
        let work = Arrange {
            before: self.shown.clone(),
            base: if replaces {
                Rows::default()
            } else {
                self.shown.clone()
            },
            batches,
            names: Arc::clone(&self.services.names),
            sort: self.sort,
            filter: self.filter.clone(),
            show_hidden: self.show_hidden,
        };
        let is_changed = std::mem::take(&mut self.is_dirty);
        let is_cancelled = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&is_cancelled);
        let arranged = cx.background_spawn(async move { work.run(replaces, &cancelled) });
        let task = cx.spawn(async move |this, cx| {
            let Some((rows, moves)) = arranged.await else {
                return;
            };
            // Fails only when the window is gone.
            let _ = this.update(cx, |this, cx| {
                this.arranging = None;
                this.waiting.drain(..taken);
                if replaces {
                    this.is_outdated = false;
                }
                this.show(rows, &moves, is_changed, cx);
                if replaces {
                    cx.emit(BrowserEvent::Refreshed);
                }
                this.arrange(cx);
                this.settle(cx);
            });
        });
        self.arranging = Some(Arranging {
            is_cancelled,
            _task: task,
        });
    }

    /// Puts other rows on screen. `moves` has the new position of each old row.
    fn show(&mut self, rows: Rows, moves: &Moves, is_changed: bool, cx: &mut Context<Self>) {
        self.shown = rows;
        let before = self.focused();
        let was_only = self.selection.is_only_focus();
        self.selection = self.selection.moved(|position| moves.get(position));
        if self.focused().is_none() {
            if before.is_some() {
                // A file that a program replaces is gone for a moment, and is the same one
                // when it comes back. One that the person filtered out is not to be touched
                // before they choose it again.
                self.chooses_found = was_only && !is_changed;
            }
            if let Some(found) = self.find_focused() {
                let how = if self.chooses_found && self.selection.is_empty() {
                    Pick::Only
                } else {
                    Pick::Visit
                };
                self.selection.pick(found, how);
            }
        }
        let is_there = self.focused().is_some();
        self.gone_from = if is_there || is_changed {
            None
        } else {
            before.or(self.gone_from)
        };
        if is_there && (is_changed || before.is_none() && !self.is_quiet) {
            cx.emit(BrowserEvent::Reveal);
        }
        self.choose_awaited(cx);
        cx.notify();
    }

    /// Finds the row with the name where the keyboard was.
    fn find_focused(&self) -> Option<usize> {
        let wanted = self.history.current().selected.as_deref()?;
        let is_drives = *self.location() == Location::Drives;
        let folder = self.focused_in.as_deref();
        (0..self.len()).find(|&position| {
            let is_in_place = |&ix: &u32| folder.is_none() || self.shown.table.folder(ix) == folder;
            let row = self.shown.visible.order.get(position);
            let entry = self
                .entry(position)
                .filter(|_| row.is_some_and(is_in_place));
            entry.is_some_and(|entry| {
                // One comes back up from `C:`, and the list says `C: Windows`.
                entry.name() == wanted || (is_drives && entry.name().starts_with(wanted))
            })
        })
    }
}

/// Where each row went when the rows changed.
struct Moves(Vec<u32>);

impl Moves {
    const GONE: u32 = u32::MAX;

    /// Tells rows apart by their number when the table only grew, else by their name.
    fn between<'a>(before: &'a Rows, after: &'a Rows, is_same_table: bool) -> Self {
        let position = |position: usize| u32::try_from(position).unwrap_or(Self::GONE);
        let old = &before.visible.order;
        let new = &after.visible.order;
        if old.is_empty() {
            return Self(Vec::new());
        }
        if is_same_table {
            let mut places = vec![Self::GONE; after.table.table().len()];
            for (at, &row) in new.iter().enumerate() {
                places[row as usize] = position(at);
            }
            return Self(old.iter().map(|&row| places[row as usize]).collect());
        }
        // Comparing numbers of folders is quicker than comparing their paths for each row.
        let mut numbers: HashMap<&Path, usize> = HashMap::new();
        let mut number_all = |rows: &'a Rows| -> Vec<usize> {
            let folders = rows.table.folders().iter();
            folders
                .map(|folder| {
                    let next = numbers.len();
                    *numbers.entry(folder).or_insert(next)
                })
                .collect()
        };
        let old_folders = number_all(before);
        let new_folders = number_all(after);
        let key = |rows: &'a Rows, folders: &[usize], row: u32| {
            let folder = rows.table.folder_number(row);
            let folder = folder.and_then(|number| folders.get(number as usize).copied());
            Some((folder, rows.table.table().get(row)?.name()))
        };
        let places: HashMap<_, _> = new
            .iter()
            .enumerate()
            .filter_map(|(at, &row)| Some((key(after, &new_folders, row)?, position(at))))
            .collect();
        let place = |&row: &u32| places.get(&key(before, &old_folders, row)?).copied();
        Self(
            old.iter()
                .map(|row| place(row).unwrap_or(Self::GONE))
                .collect(),
        )
    }

    fn get(&self, position: usize) -> Option<usize> {
        let to = *self.0.get(position)?;
        (to != Self::GONE).then_some(to as usize)
    }
}

/// Everything an arrangement needs, so that it can run anywhere.
struct Arrange {
    /// What is on screen, to find the same rows again.
    before: Rows,
    base: Rows,
    batches: Vec<Arc<Found>>,
    names: Arc<dyn Collation>,
    sort: Sort,
    filter: Filter,
    show_hidden: bool,
}

impl Arrange {
    /// Gives nothing when cancelled.
    fn run(self, replaces: bool, is_cancelled: &AtomicBool) -> Option<(Rows, Moves)> {
        let cancelled = || is_cancelled.load(Ordering::Relaxed);
        let mut rows = self.base;
        let is_sorted = self.batches.is_empty() && rows.sort == self.sort;
        if !self.batches.is_empty() {
            // Copies the table while the window shows it, and only then.
            let table = Arc::make_mut(&mut rows.table);
            for batch in &self.batches {
                if table.append(batch).is_err() {
                    // Over four billion letters in the names of one folder: show those.
                    break;
                }
            }
        }
        if !is_sorted {
            let order = sorted_found(&rows.table, self.sort, &*self.names, &cancelled)?;
            rows.sorted = Arc::new(order);
            rows.sort = self.sort;
        }
        rows.visible = Arc::new(visible(
            rows.table.table(),
            &rows.sorted,
            &self.filter,
            self.show_hidden,
            &cancelled,
        )?);
        let moves = Moves::between(&self.before, &rows, !replaces);
        Some((rows, moves))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use fm_core::{EntryTable, RawEntry};
    use fm_engine::{Change, OpenError};
    use fm_testkit::{
        Answer, FakeClipboard, FakeDisk, FakeIcons, FakePlaces, FakePreview, FakeSound, FakeSource,
        FakeTools, FakeWatch, Gate, WatchAnswer, folder,
    };
    use gpui::{Entity, TestAppContext};

    use super::*;

    struct ByUnit;
    impl Collation for ByUnit {
        fn key(&self, name: &[u16], out: &mut Vec<u8>) {
            out.extend(name.iter().flat_map(|unit| unit.to_be_bytes()));
        }
    }

    #[derive(Default)]
    struct Opened(Mutex<Vec<PathBuf>>);
    impl Opener for Opened {
        fn open(&self, path: &Path) -> Result<(), OpenError> {
            self.0.lock().unwrap().push(path.to_owned());
            if path.ends_with("broken.txt") {
                return Err(OpenError::NoApplication);
            }
            Ok(())
        }

        fn follow(&self, link: &Path) -> Result<Behind, OpenError> {
            match link.file_name().and_then(|name| name.to_str()) {
                Some("bin") => Ok(Behind::Folder(r"C:\usr\bin".into())),
                Some("awk") => Ok(Behind::File(r"C:\usr\bin\gawk".into())),
                _ => Err(OpenError::DeadLink),
            }
        }
    }

    struct NoDates;
    impl DateText for NoDates {
        fn date(&self, _: i64) -> String {
            String::new()
        }
    }

    struct Test<'a> {
        source: Arc<FakeSource>,
        watch: Arc<FakeWatch>,
        opened: Arc<Opened>,
        browser: Entity<Browser>,
        cx: &'a mut TestAppContext,
    }

    impl<'a> Test<'a> {
        /// Starts in `C:\`, which holds `answer`.
        fn new(answer: Answer, cx: &'a mut TestAppContext) -> Self {
            cx.executor().allow_parking();
            let source = Arc::new(FakeSource::default());
            source.set(r"C:\", answer);
            source.set_drives(Answer::names(&["C: Windows\\", "D:\\"]));
            let watch = Arc::new(FakeWatch::default());
            let opened = Arc::new(Opened::default());
            let services = Services {
                lister: Lister::new(source.clone()),
                finder: Finder::new(source.clone()),
                watcher: Watcher::new(watch.clone()),
                names: Arc::new(ByUnit),
                opener: opened.clone(),
                dates: Arc::new(NoDates),
                icons: Arc::new(FakeIcons::default()),
                jobs: Jobs::new(Arc::new(FakeDisk::new()), Arc::new(FakeDisk::new())),
                clipboard: Arc::new(FakeClipboard::default()),
                previews: Arc::new(FakePreview::default()),
                sounds: Arc::new(FakeSound::default()),
                tools: Arc::new(FakeTools::new(false)),
                places: Arc::new(FakePlaces::default()),
            };
            let browser = cx.new(|cx| Browser::new(services, folder(r"C:\"), cx));
            Self {
                source,
                watch,
                opened,
                browser,
                cx,
            }
        }

        fn until(&mut self, what: &str, condition: impl Fn(&Browser) -> bool) {
            let start = Instant::now();
            loop {
                self.cx.run_until_parked();
                if self
                    .browser
                    .read_with(self.cx, |browser, _| condition(browser))
                {
                    return;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "timed out: {what}; shown: {:?}, {:?}",
                    self.shown(),
                    self.browser
                        .read_with(self.cx, |browser, _| browser.status())
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn ready(&mut self) {
            self.until("the folder", |browser| browser.status() == Status::Ready);
        }

        fn act(&mut self, action: impl FnOnce(&mut Browser, &mut Context<Browser>)) {
            self.browser.update(self.cx, action);
        }

        /// The names on screen; the selected one in brackets.
        fn shown(&mut self) -> Vec<String> {
            self.browser.read_with(self.cx, |browser, _| {
                (0..browser.len())
                    .map(|position| {
                        let name = browser.entry(position).unwrap().display_name();
                        if browser.focused() == Some(position) {
                            format!("[{name}]")
                        } else {
                            name
                        }
                    })
                    .collect()
            })
        }

        fn select(&mut self, name: &str) {
            let position = self.shown().iter().position(|shown| shown == name).unwrap();
            self.act(|browser, cx| browser.select(position, cx));
        }

        fn chosen(&mut self) -> Vec<String> {
            self.browser.read_with(self.cx, |browser, _| {
                let names = browser.chosen().into_iter();
                names
                    .map(|path| path.strip_prefix(r"C:\").unwrap().display().to_string())
                    .collect()
            })
        }

        fn location(&mut self) -> Location {
            self.browser
                .read_with(self.cx, |browser, _| browser.location().clone())
        }

        fn status(&mut self) -> Status {
            self.browser
                .read_with(self.cx, |browser, _| browser.status())
        }
    }

    #[gpui::test]
    fn entries_show_sorted_with_folders_first(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["b", "z\\"]).then(&["a"]), cx);
        test.ready();
        assert_eq!(test.shown(), ["z", "a", "b"]);
    }

    #[gpui::test]
    fn entries_show_before_the_end(cx: &mut TestAppContext) {
        let gate = Gate::default();
        let answer = Answer::names(&["b"]).then(&["a"]).behind(&gate);
        let mut test = Test::new(answer, cx);

        gate.allow(1);
        test.until("the first batch", |browser| browser.len() == 1);
        assert_eq!(test.status(), Status::Loading);
        test.select("b");

        gate.allow(2);
        test.ready();
        assert_eq!(test.shown(), ["a", "[b]"]);
    }

    #[gpui::test]
    fn a_folder_that_was_left_never_shows_up_later(cx: &mut TestAppContext) {
        let gate = Gate::default();
        let mut test = Test::new(Answer::names(&["old 1"]).then(&["old 2"]).behind(&gate), cx);
        test.source.set(r"C:\new", Answer::names(&["new"]));
        gate.allow(1);
        test.until("the first batch", |browser| browser.len() == 1);

        test.act(|browser, cx| browser.go(folder(r"C:\new"), cx));
        assert_eq!(test.shown(), [""; 0]);
        gate.allow(5);
        test.ready();
        std::thread::sleep(Duration::from_millis(20));
        test.cx.run_until_parked();

        assert_eq!(test.shown(), ["new"]);
    }

    #[gpui::test]
    fn going_up_selects_where_one_came_from(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a\\", "sub\\"]), cx);
        test.source.set(r"C:\sub", Answer::names(&["x"]));
        test.ready();
        test.select("sub");
        test.act(|browser, cx| browser.open_focused(cx));
        test.ready();
        assert_eq!(test.shown(), ["x"]);

        test.act(|browser, cx| browser.up(cx));
        test.ready();
        assert_eq!(test.shown(), ["a", "[sub]"]);

        test.act(|browser, cx| browser.up(cx));
        test.ready();
        assert_eq!(test.location(), Location::Drives);
        assert_eq!(test.shown(), ["[C: Windows]", "D:"]);
    }

    #[gpui::test]
    fn going_back_restores_the_selection(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a", "b", "sub\\"]), cx);
        test.source.set(r"C:\sub", Answer::names(&["x"]));
        test.ready();
        test.select("b");
        test.act(|browser, cx| browser.go(folder(r"C:\sub"), cx));
        test.ready();
        test.select("x");

        test.act(|browser, cx| browser.back(cx));
        test.ready();
        assert_eq!(test.shown(), ["sub", "a", "[b]"]);

        test.act(|browser, cx| browser.forward(cx));
        test.ready();
        assert_eq!(test.shown(), ["[x]"]);
    }

    #[gpui::test]
    fn the_same_name_stays_selected(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a", "b", "c"]), cx);
        test.ready();
        test.select("b");

        test.act(|browser, cx| browser.sort_by(SortBy::Name, cx));
        test.ready();
        assert_eq!(test.shown(), ["c", "[b]", "a"]);

        test.act(|browser, cx| browser.set_filter("b", cx));
        test.ready();
        assert_eq!(test.shown(), ["[b]"]);
        test.act(|browser, cx| browser.set_filter("a", cx));
        test.ready();
        assert_eq!(test.shown(), ["a"]);
        test.act(|browser, cx| browser.set_filter("", cx));
        test.ready();
        assert_eq!(test.shown(), ["c", "[b]", "a"]);

        test.source.set(r"C:\", Answer::names(&["a0", "a", "b"]));
        test.act(|browser, cx| browser.refresh(cx));
        test.ready();
        assert_eq!(test.shown(), ["[b]", "a0", "a"]);

        test.source.set(r"C:\", Answer::names(&["a"]));
        test.act(|browser, cx| browser.refresh(cx));
        test.ready();
        assert_eq!(test.shown(), ["a"]);
    }

    #[gpui::test]
    fn a_refresh_keeps_the_chosen_names(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a", "c", "e", "g"]), cx);
        test.ready();
        test.act(|browser, cx| {
            browser.pick(0, Pick::Only, cx);
            browser.pick(2, Pick::Toggle, cx);
            browser.pick(3, Pick::Toggle, cx);
        });
        assert_eq!(test.chosen(), ["a", "e", "g"]);

        test.source
            .set(r"C:\", Answer::names(&["b", "a", "e", "c", "d"]));
        test.watch.report(r"C:\", Change::Changed);
        test.until("the change", |browser| browser.len() == 5);
        assert_eq!(test.chosen(), ["a", "e"]);

        test.act(|browser, cx| browser.sort_by(SortBy::Name, cx));
        test.ready();
        assert_eq!(test.chosen(), ["e", "a"]);
    }

    #[gpui::test]
    fn a_row_hidden_by_the_filter_is_no_longer_chosen(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a", "b", "c"]), cx);
        test.ready();
        test.act(|browser, cx| {
            browser.pick(1, Pick::Only, cx);
            browser.pick(0, Pick::Toggle, cx);
        });
        assert_eq!(test.chosen(), ["a", "b"]);
        for (filter, chosen) in [
            ("b", vec!["b"]),
            ("", vec!["b"]),
            ("c", vec![]),
            ("", vec![]),
        ] {
            test.act(|browser, cx| browser.set_filter(filter, cx));
            test.ready();
            assert_eq!(test.chosen(), chosen, "{filter}");
        }
    }

    #[gpui::test]
    fn a_file_that_is_replaced_stays_chosen(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a", "b"]), cx);
        test.ready();
        test.select("b");
        for names in [&["a"][..], &["a", "b"]] {
            test.source.set(r"C:\", Answer::names(names));
            test.act(|browser, cx| browser.refresh(cx));
            test.ready();
        }
        assert_eq!(test.chosen(), ["b"]);
    }

    #[gpui::test]
    fn drives_are_never_chosen_for_anything(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a"]), cx);
        test.ready();
        test.act(|browser, cx| browser.up(cx));
        test.ready();
        test.act(|browser, cx| browser.choose_all(cx));
        assert_eq!(test.chosen(), [""; 0]);
    }

    #[gpui::test]
    fn a_refresh_keeps_the_old_list_until_the_new_one_is_complete(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a", "b"]), cx);
        test.ready();
        let gate = Gate::default();
        test.source
            .set(r"C:\", Answer::names(&["c"]).then(&["d"]).behind(&gate));

        test.act(|browser, cx| browser.refresh(cx));
        gate.allow(1);
        std::thread::sleep(Duration::from_millis(20));
        test.cx.run_until_parked();
        assert_eq!(test.shown(), ["a", "b"]);
        test.act(|browser, cx| browser.set_filter("b", cx));
        test.until("the filter", |browser| browser.len() == 1);
        test.act(|browser, cx| browser.set_filter("", cx));

        gate.allow(2);
        test.ready();
        assert_eq!(test.shown(), ["c", "d"]);

        test.source.set(r"C:\", Answer::default());
        test.act(|browser, cx| browser.refresh(cx));
        test.ready();
        assert_eq!(test.shown(), [""; 0]);
    }

    #[gpui::test]
    fn up_from_a_folder_that_is_gone_finds_one_that_is_there(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a\\"]), cx);
        test.source.set(r"C:\a\b\c", Answer::names(&["x"]));
        test.ready();
        test.act(|browser, cx| browser.go(folder(r"C:\a\b\c"), cx));
        test.ready();

        test.source.remove(r"C:\a\b\c");
        test.act(|browser, cx| browser.refresh(cx));
        let gone = Status::Failed(ListError::NotFound);
        test.until("the error", |browser| browser.status() == gone);
        assert_eq!(test.shown(), [""; 0]);
        assert_eq!(test.location(), folder(r"C:\a\b\c"));

        test.act(|browser, cx| browser.up(cx));
        test.ready();
        assert_eq!(test.location(), folder(r"C:\"));
        test.act(|browser, cx| browser.back(cx));
        assert_eq!(test.location(), folder(r"C:\a\b\c"));
    }

    #[gpui::test]
    fn up_to_a_folder_that_cannot_be_read_says_so(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a\\"]), cx);
        test.source
            .set(r"C:\a", Answer::error(ListError::AccessDenied));
        test.source.set(r"C:\a\b", Answer::names(&["x"]));
        test.ready();
        test.act(|browser, cx| browser.go(folder(r"C:\a\b"), cx));
        test.ready();

        test.act(|browser, cx| browser.up(cx));
        let denied = Status::Failed(ListError::AccessDenied);
        test.until("the error", |browser| browser.status() == denied);
        assert_eq!(test.location(), folder(r"C:\a"));
    }

    #[gpui::test]
    fn enter_on_a_file_opens_it_once(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a.txt", "broken.txt"]), cx);
        test.ready();
        test.act(|browser, cx| browser.open_focused(cx));
        test.cx.run_until_parked();
        assert!(test.opened.0.lock().unwrap().is_empty());

        test.select("a.txt");
        test.act(|browser, cx| browser.open_focused(cx));
        test.cx.run_until_parked();
        assert_eq!(*test.opened.0.lock().unwrap(), [PathBuf::from(r"C:\a.txt")]);
        assert_eq!(test.location(), folder(r"C:\"));
        test.browser
            .read_with(test.cx, |browser, _| assert_eq!(browser.notice(), None));

        test.select("broken.txt");
        test.act(|browser, cx| browser.open_focused(cx));
        test.cx.run_until_parked();
        test.browser.read_with(test.cx, |browser, _| {
            assert!(matches!(
                browser.notice(),
                Some(Notice::CannotOpen {
                    error: OpenError::NoApplication,
                    ..
                })
            ));
        });
    }

    /// What Linux links look like: Windows does not say that one leads to a folder.
    #[gpui::test]
    fn links_are_followed_when_opened(cx: &mut TestAppContext) {
        let mut links = EntryTable::default();
        for name in ["awk", "bin", "dead"] {
            let name: Vec<u16> = name.encode_utf16().collect();
            let link = RawEntry {
                name: &name,
                size: 7,
                modified: 0,
                attributes: 0x400,
                reparse_tag: 0xA000_001D,
                drive: None,
            };
            links.push(link).unwrap();
        }
        let mut test = Test::new(Answer::default().then_table(links), cx);
        test.source.set(r"C:\usr\bin", Answer::names(&["gawk"]));
        test.ready();
        test.select("awk");
        test.act(|browser, cx| browser.open_focused(cx));
        test.cx.run_until_parked();
        let opened = [PathBuf::from(r"C:\usr\bin\gawk")];
        assert_eq!(*test.opened.0.lock().unwrap(), opened);

        test.select("dead");
        test.act(|browser, cx| browser.open_focused(cx));
        test.cx.run_until_parked();
        test.browser.read_with(test.cx, |browser, _| {
            let Some(Notice::CannotOpen { error, .. }) = browser.notice() else {
                panic!("no notice");
            };
            assert_eq!(*error, OpenError::DeadLink);
        });

        // Somewhere else by the time the answer is there.
        test.select("bin");
        test.act(|browser, cx| {
            browser.open_focused(cx);
            browser.select(0, cx);
        });
        test.cx.run_until_parked();
        assert_eq!(test.location(), folder(r"C:\"));

        test.select("bin");
        test.act(|browser, cx| browser.open_focused(cx));
        test.cx.run_until_parked();
        assert_eq!(test.location(), folder(r"C:\usr\bin"));
        assert_eq!(*test.opened.0.lock().unwrap(), opened);
    }

    #[gpui::test]
    fn moving_in_a_list_without_rows_does_nothing(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a"]), cx);
        test.ready();
        test.act(|browser, cx| browser.set_filter("zzz", cx));
        test.ready();
        for _ in 0..2 {
            test.act(|browser, cx| {
                browser.move_by(1, Pick::Only, cx);
                browser.move_by(-10, Pick::Only, cx);
                browser.select(0, cx);
                browser.select(usize::MAX, cx);
                browser.jump_to("a", true, cx);
                browser.open_focused(cx);
            });
            assert_eq!(test.shown(), [""; 0]);
            test.source.set(r"C:\", Answer::default());
            test.act(|browser, cx| browser.refresh(cx));
            test.ready();
        }
    }

    #[gpui::test]
    fn moving_stops_at_both_ends(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a", "b", "c"]), cx);
        test.ready();
        test.act(|browser, cx| browser.move_by(1, Pick::Only, cx));
        assert_eq!(test.shown(), ["[a]", "b", "c"]);
        test.act(|browser, cx| browser.move_by(-5, Pick::Only, cx));
        assert_eq!(test.shown(), ["[a]", "b", "c"]);
        test.act(|browser, cx| browser.move_by(1, Pick::Only, cx));
        assert_eq!(test.shown(), ["a", "[b]", "c"]);
        test.act(|browser, cx| browser.move_by(isize::MAX, Pick::Only, cx));
        assert_eq!(test.shown(), ["a", "b", "[c]"]);
    }

    #[gpui::test]
    fn when_the_selected_file_disappears_the_keys_go_on_from_there(cx: &mut TestAppContext) {
        for (rows, expected) in [(1, "[d]"), (-1, "[b]"), (9, "[e]")] {
            let mut test = Test::new(Answer::names(&["a", "b", "c", "d", "e"]), cx);
            test.ready();
            test.select("c");
            test.source
                .set(r"C:\", Answer::names(&["a", "b", "d", "e"]));
            test.watch.report(r"C:\", Change::Changed);
            test.until("the change", |browser| browser.len() == 4);
            assert_eq!(test.shown(), ["a", "b", "d", "e"]);

            test.act(|browser, cx| browser.move_by(rows, Pick::Only, cx));
            assert!(test.shown().contains(&expected.to_owned()), "{rows}");
        }
    }

    #[gpui::test]
    fn a_refresh_watches_anew(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a"]), cx);
        test.ready();
        let before = test.watch.started();
        test.act(|browser, cx| browser.refresh(cx));
        test.ready();
        assert_eq!(test.watch.started(), before + 1);
    }

    #[gpui::test]
    fn typing_jumps_to_a_name(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["Tiếng", "Tài", "ab", "tim"]), cx);
        test.ready();
        assert_eq!(test.shown(), ["Tiếng", "Tài", "ab", "tim"]);

        test.act(|browser, cx| browser.jump_to("ti", false, cx));
        assert_eq!(test.shown(), ["[Tiếng]", "Tài", "ab", "tim"]);
        // More letters of the same word stay where they still fit.
        test.act(|browser, cx| browser.jump_to("tie", false, cx));
        assert_eq!(test.shown(), ["[Tiếng]", "Tài", "ab", "tim"]);
        test.act(|browser, cx| browser.jump_to("nothing", false, cx));
        assert_eq!(test.shown(), ["[Tiếng]", "Tài", "ab", "tim"]);
        // The next name starts over at the end.
        for expected in [1, 3, 0] {
            test.act(|browser, cx| browser.jump_to("t", true, cx));
            let selected = test
                .browser
                .read_with(test.cx, |browser, _| browser.focused());
            assert_eq!(selected, Some(expected));
        }
    }

    #[gpui::test]
    fn a_filter_typed_just_before_a_refresh_still_applies(cx: &mut TestAppContext) {
        let gate = Gate::default();
        let mut test = Test::new(Answer::names(&["a", "b"]), cx);
        test.ready();
        test.source
            .set(r"C:\", Answer::names(&["a", "b"]).behind(&gate));
        test.act(|browser, cx| {
            browser.set_filter("b", cx);
            browser.refresh(cx);
        });
        test.cx.run_until_parked();
        assert_eq!(test.shown(), ["b"]);
        gate.allow(5);
        test.ready();
        assert_eq!(test.shown(), ["b"]);
    }

    #[gpui::test]
    fn hidden_entries_show_on_request(cx: &mut TestAppContext) {
        let mut table = fm_testkit::table(&["a"]);
        table
            .push(RawEntry {
                name: &[u16::from(b'h')],
                size: 0,
                modified: 0,
                attributes: 2,
                reparse_tag: 0,
                drive: None,
            })
            .unwrap();
        let mut test = Test::new(Answer::default().then_table(table), cx);
        test.ready();
        assert_eq!(test.shown(), ["a"]);
        test.browser
            .read_with(test.cx, |browser, _| assert_eq!(browser.hidden(), 1));

        test.act(|browser, cx| browser.toggle_hidden(cx));
        test.ready();
        assert_eq!(test.shown(), ["a", "h"]);
    }

    #[gpui::test]
    fn a_silent_folder_can_be_left(cx: &mut TestAppContext) {
        let gate = Gate::default();
        let mut test = Test::new(Answer::names(&["a"]), cx);
        test.source
            .set(r"\\dead\share\", Answer::default().behind(&gate));
        test.act(|browser, cx| browser.go(folder(r"\\dead\share\"), cx));
        test.until("the delay", |browser| browser.status() == Status::Slow);

        test.act(|browser, cx| browser.back(cx));
        test.ready();
        assert_eq!(test.shown(), ["a"]);
        gate.allow(1);
    }

    #[gpui::test]
    fn a_typed_path_that_leads_nowhere_changes_nothing(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a"]), cx);
        test.source.set(r"D:\x", Answer::names(&["x"]));
        test.ready();
        test.act(|browser, cx| assert!(!browser.go_to_text("docs", cx)));
        assert_eq!(test.location(), folder(r"C:\"));
        test.browser.read_with(test.cx, |browser, _| {
            assert_eq!(browser.notice(), Some(&Notice::NotAPath));
        });

        test.act(|browser, cx| assert!(browser.go_to_text("d:/x", cx)));
        test.ready();
        assert_eq!(test.shown(), ["x"]);
        test.browser
            .read_with(test.cx, |browser, _| assert_eq!(browser.notice(), None));
    }

    impl Test<'_> {
        /// Tells that `C:\` changed.
        fn change(&mut self) {
            self.watch.report(r"C:\", Change::Changed);
        }

        fn watched(&mut self) {
            let start = Instant::now();
            while self.watch.running().is_empty() {
                assert!(start.elapsed() < Duration::from_secs(5), "never watched");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// Lets everything happen that is going to.
        fn settle(&mut self) {
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(10));
                self.cx.run_until_parked();
            }
        }

        fn reads(&self) -> usize {
            self.source.calls().len()
        }
    }

    #[gpui::test]
    fn a_new_file_shows_up_by_itself(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["ab", "broken.txt", "x"]), cx);
        test.ready();
        test.watched();
        test.select("broken.txt");
        test.act(|browser, cx| browser.set_filter("b", cx));
        test.ready();
        test.act(|browser, cx| browser.open_focused(cx));
        test.until("the message", |browser| browser.notice().is_some());

        test.source
            .set(r"C:\", Answer::names(&["ab", "abc", "broken.txt", "x"]));
        test.change();
        test.until("the new file", |browser| browser.len() == 3);

        assert_eq!(test.shown(), ["ab", "abc", "[broken.txt]"]);
        test.browser
            .read_with(test.cx, |browser, _| assert!(browser.notice().is_some()));
    }

    #[gpui::test]
    fn a_refresh_by_itself_is_not_announced(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a"]), cx);
        test.ready();
        test.watched();
        let gate = Gate::default();
        test.source
            .set(r"C:\", Answer::names(&["a", "b"]).behind(&gate));
        test.change();
        test.settle();
        assert_eq!(test.reads(), 2);
        assert_eq!(test.status(), Status::Ready);
        gate.allow(2);
        test.until("the new file", |browser| browser.len() == 2);
        assert_eq!(test.status(), Status::Ready);
    }

    #[gpui::test]
    fn changes_during_a_read_lead_to_one_more(cx: &mut TestAppContext) {
        let gate = Gate::default();
        let mut test = Test::new(Answer::names(&["a"]).behind(&gate), cx);
        test.watched();
        test.settle();
        assert_eq!(test.reads(), 1);
        for _ in 0..3 {
            test.change();
            test.settle();
        }
        assert_eq!(test.reads(), 1);

        test.source.set(r"C:\", Answer::names(&["a", "b"]));
        gate.allow(2);
        test.until("the new file", |browser| browser.len() == 2);
        test.settle();
        assert_eq!(test.reads(), 2);
    }

    #[gpui::test]
    fn a_watch_that_is_late_leads_to_one_more_read(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a"]), cx);
        test.ready();
        let gate = Gate::default();
        test.watch.set(r"C:\new", WatchAnswer::Hangs(gate.clone()));
        test.source.set(r"C:\new", Answer::names(&["x"]));
        test.act(|browser, cx| browser.go(folder(r"C:\new"), cx));
        test.settle();
        assert_eq!(test.reads(), 1);
        test.cx.executor().advance_clock(Duration::from_millis(200));
        test.ready();
        assert_eq!(test.shown(), ["x"]);
        assert_eq!(test.reads(), 2);

        gate.allow(1);
        test.settle();
        assert_eq!(test.reads(), 3);
    }

    #[gpui::test]
    fn a_lost_connection_keeps_the_list(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a", "b"]), cx);
        test.ready();
        test.watched();
        test.select("b");
        test.source
            .set(r"C:\", Answer::error(ListError::Unreachable));
        test.change();
        let lost = Status::Outdated(ListError::Unreachable);
        test.until("the loss", |browser| browser.status() == lost);
        assert_eq!(test.shown(), ["a", "[b]"]);
        test.act(|browser, cx| browser.set_filter("b", cx));
        test.until("the filter", |browser| browser.len() == 1);

        test.source.set(r"C:\", Answer::names(&["b", "bc"]));
        test.change();
        test.ready();
        test.until("the new file", |browser| browser.len() == 2);
        assert_eq!(test.shown(), ["[b]", "bc"]);
    }

    #[gpui::test]
    fn a_folder_that_was_deleted_shows_nothing(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a", "b"]), cx);
        test.ready();
        test.watched();
        test.watch.report(r"C:\", Change::Lost(ListError::NotFound));
        let gone = Status::Failed(ListError::NotFound);
        test.until("the loss", |browser| browser.status() == gone);
        assert_eq!(test.shown(), [""; 0]);
    }

    #[gpui::test]
    fn a_slow_folder_gets_time_to_rest(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a"]), cx);
        test.ready();
        test.watched();
        let gate = Gate::default();
        test.source.set(r"C:\", Answer::names(&["b"]).behind(&gate));
        test.change();
        test.settle();
        assert_eq!(test.reads(), 2);
        test.cx.executor().advance_clock(Duration::from_secs(3));
        gate.allow(2);
        test.until("the read", |browser| {
            browser.entry(0).unwrap().display_name() == "b"
        });

        test.source.set(r"C:\", Answer::names(&["c"]));
        test.change();
        test.settle();
        test.cx.executor().advance_clock(Duration::from_secs(5));
        test.settle();
        assert_eq!(test.reads(), 2);
        test.cx.executor().advance_clock(Duration::from_secs(1));
        test.settle();
        assert_eq!(test.reads(), 3);
        assert_eq!(test.shown(), ["c"]);
    }

    #[gpui::test]
    fn a_list_out_of_sight_is_not_followed(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a", "b"]), cx);
        test.ready();
        test.watched();
        test.act(|browser, cx| browser.set_visible(false, cx));
        test.settle();
        assert!(test.watch.running().is_empty());

        let gate = Gate::default();
        test.source.set(r"C:\", Answer::names(&["c"]).behind(&gate));
        test.act(|browser, cx| browser.set_visible(true, cx));
        test.watched();
        test.settle();
        assert_eq!(test.shown(), ["a", "b"]);
        assert_eq!(test.status(), Status::Ready);
        gate.allow(2);
        test.until("the new list", |browser| browser.len() == 1);
        assert_eq!(test.shown(), ["c"]);
        assert_eq!(test.reads(), 2);
    }
}
