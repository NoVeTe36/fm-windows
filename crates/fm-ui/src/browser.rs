use std::ffi::OsStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use fm_core::{
    Collation, Entry, EntryTable, Filter, History, Location, Sort, SortBy, Visible, sorted, visible,
};
use fm_engine::{DateText, Event, ListError, Lister, OpenError, Opener};
use gpui::{AppContext, Context, EventEmitter, Task};

/// What the window needs from the system.
pub struct Services {
    pub lister: Lister,
    pub names: Arc<dyn Collation>,
    pub opener: Arc<dyn Opener>,
    pub dates: Arc<dyn DateText>,
}

/// How far reading the current location has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Loading,
    /// The drive or server has not answered for a while.
    Slow,
    Ready,
    /// Entries read before the failure are still shown.
    Failed(ListError),
}

/// Something that went wrong without changing the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    NotAPath,
    CannotOpen { name: String, error: OpenError },
}

/// What the parts of the window around the list need to know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserEvent {
    /// Another location is shown.
    Moved,
    /// The selected row should be brought into view.
    Reveal,
}

/// One list: where it is, what it shows, and what is selected.
///
/// Sorting and filtering run in the background and replace the shown rows in one step.
pub struct Browser {
    services: Services,
    history: History,
    shown: Rows,
    /// Position of the selected row, found by the name that `history` remembers.
    selected: Option<usize>,
    sort: Sort,
    filter: Filter,
    show_hidden: bool,
    notice: Option<Notice>,

    /// Replaced, and so cancelled, by the next location.
    reading: Task<()>,
    /// How reading ended, once it did.
    outcome: Option<Result<(), ListError>>,
    is_slow: bool,
    /// Read, but not yet among the shown rows.
    waiting: Vec<Arc<EntryTable>>,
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
    table: Arc<EntryTable>,
    /// All rows of the table, ordered by `sort`.
    sorted: Arc<Vec<u32>>,
    sort: Sort,
    visible: Arc<Visible>,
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
        let mut browser = Self {
            services,
            history: History::new(start),
            shown: Rows::default(),
            selected: None,
            sort: Sort::default(),
            filter: Filter::default(),
            show_hidden: false,
            notice: None,
            reading: Task::ready(()),
            outcome: None,
            is_slow: false,
            waiting: Vec::new(),
            is_outdated: false,
            is_climbing: false,
            arranging: None,
            is_dirty: false,
        };
        browser.read(cx);
        browser
    }

    pub fn location(&self) -> &Location {
        &self.history.current().location
    }

    pub fn status(&self) -> Status {
        match self.outcome {
            Some(Err(error)) => Status::Failed(error),
            Some(Ok(())) if self.waiting.is_empty() && !self.is_outdated => Status::Ready,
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
        self.shown.table.len()
    }

    /// How many entries are left out for being hidden.
    pub fn hidden(&self) -> usize {
        self.shown.visible.hidden
    }

    pub fn entry(&self, position: usize) -> Option<Entry<'_>> {
        let ix = *self.shown.visible.order.get(position)?;
        self.shown.table.get(ix)
    }

    pub fn date(&self, modified: i64) -> String {
        self.services.dates.date(modified)
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn sort(&self) -> Sort {
        self.sort
    }

    pub fn is_filtered(&self) -> bool {
        !self.filter.is_empty()
    }

    #[cfg(test)]
    pub fn shows_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn can_go_back(&self) -> bool {
        self.history.can_go_back()
    }

    pub fn can_go_forward(&self) -> bool {
        self.history.can_go_forward()
    }

    /// Shows another location. For the current one, this is a refresh.
    pub fn go(&mut self, to: Location, cx: &mut Context<Self>) {
        if to == *self.location() {
            self.refresh(cx);
            return;
        }
        self.history.visit(to);
        self.moved(cx);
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
        self.is_outdated = true;
        // Reading stops an arrangement that is under way, but its order or filter still counts.
        self.is_dirty |= self.arranging.is_some();
        self.read(cx);
        self.arrange(cx);
        cx.notify();
    }

    /// Opens the selected folder here, or the selected file with its application.
    pub fn open_selected(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.selected.and_then(|position| self.entry(position)) else {
            return;
        };
        let target = self.location().child(entry.name());
        if entry.is_folder() {
            self.go(target, cx);
            return;
        }
        let Location::Folder(path) = target else {
            return;
        };
        let name = entry.display_name();
        self.notice = None;
        cx.notify();
        let opener = Arc::clone(&self.services.opener);
        let opened = cx.background_spawn(async move { opener.open(&path) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = opened.await {
                // Fails only when the window is gone.
                let _ = this.update(cx, |this, cx| {
                    this.notice = Some(Notice::CannotOpen { name, error });
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Selects a row; past the end means the last one.
    pub fn select(&mut self, position: usize, cx: &mut Context<Self>) {
        let position = position.min(self.len().saturating_sub(1));
        let Some(entry) = self.entry(position) else {
            return;
        };
        let name = entry.name().to_vec();
        self.history.select(Some(name));
        self.selected = Some(position);
        self.notice = None;
        cx.emit(BrowserEvent::Reveal);
        cx.notify();
    }

    /// Moves the selection by some rows; without one, selects the first row.
    pub fn move_by(&mut self, rows: isize, cx: &mut Context<Self>) {
        let position = self
            .selected
            .map_or(0, |position| position.saturating_add_signed(rows));
        self.select(position, cx);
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
            .selected
            .map_or(0, |position| position + usize::from(is_next));
        let typed = Filter::new(typed);
        let found = (start..len).chain(0..start.min(len)).find(|&position| {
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
        self.sort = Sort { by, descending };
        self.rearrange(cx);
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
        self.rearrange(cx);
    }

    /// Starts over for a new current place.
    fn moved(&mut self, cx: &mut Context<Self>) {
        self.shown = Rows::default();
        self.selected = None;
        self.filter = Filter::default();
        self.notice = None;
        self.is_outdated = false;
        self.read(cx);
        cx.emit(BrowserEvent::Moved);
        cx.notify();
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.outcome = None;
        self.is_slow = false;
        self.is_climbing = false;
        self.waiting.clear();
        self.arranging = None;
        let listing = self.services.lister.open(self.location().clone());
        self.reading = cx.spawn(async move |this, cx| {
            loop {
                // A reader that stops without a word has crashed.
                let first = listing.events.recv().await;
                let first = first.unwrap_or(Event::Failed(ListError::Other { code: 0 }));
                let mut events = vec![first];
                while let Ok(event) = listing.events.try_recv() {
                    events.push(event);
                }
                let is_over = this.update(cx, |this, cx| this.take(events, cx));
                if is_over.unwrap_or(true) {
                    return;
                }
            }
        });
    }

    /// Takes in what was read. Returns whether that was the end.
    fn take(&mut self, events: Vec<Event>, cx: &mut Context<Self>) -> bool {
        for event in events {
            match event {
                Event::Batch(batch) => {
                    self.is_slow = false;
                    self.waiting.push(Arc::new(batch));
                }
                Event::Slow => self.is_slow = true,
                Event::Done => self.outcome = Some(Ok(())),
                Event::Failed(error) => {
                    if self.is_climbing
                        && let Some(parent) = self.location().parent()
                    {
                        self.history.replace(parent);
                        self.moved(cx);
                        self.is_climbing = true;
                        return true;
                    }
                    self.outcome = Some(Err(error));
                }
            }
        }
        self.arrange(cx);
        cx.notify();
        self.outcome.is_some()
    }

    /// Arranges again from the start, for another order or filter.
    fn rearrange(&mut self, cx: &mut Context<Self>) {
        self.is_dirty = true;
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
        let takes_waiting = !self.is_outdated || self.outcome.is_some();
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
        let arranged = cx.background_spawn(async move { work.run(&cancelled) });
        let task = cx.spawn(async move |this, cx| {
            let Some(rows) = arranged.await else {
                return;
            };
            // Fails only when the window is gone.
            let _ = this.update(cx, |this, cx| {
                this.arranging = None;
                this.waiting.drain(..taken);
                if replaces {
                    this.is_outdated = false;
                }
                this.show(rows, is_changed, cx);
                this.arrange(cx);
            });
        });
        self.arranging = Some(Arranging {
            is_cancelled,
            _task: task,
        });
    }

    fn show(&mut self, rows: Rows, is_changed: bool, cx: &mut Context<Self>) {
        self.shown = rows;
        let had_selection = self.selected.is_some();
        self.selected = self.find_selected();
        if self.selected.is_some() && (is_changed || !had_selection) {
            cx.emit(BrowserEvent::Reveal);
        }
        cx.notify();
    }

    /// Finds the row with the name that should be selected.
    fn find_selected(&self) -> Option<usize> {
        let wanted = self.history.current().selected.as_deref()?;
        let is_drives = *self.location() == Location::Drives;
        (0..self.len()).find(|&position| {
            self.entry(position).is_some_and(|entry| {
                // One comes back up from `C:`, and the list says `C: Windows`.
                entry.name() == wanted || (is_drives && entry.name().starts_with(wanted))
            })
        })
    }
}

/// Everything an arrangement needs, so that it can run anywhere.
struct Arrange {
    base: Rows,
    batches: Vec<Arc<EntryTable>>,
    names: Arc<dyn Collation>,
    sort: Sort,
    filter: Filter,
    show_hidden: bool,
}

impl Arrange {
    /// Gives nothing when cancelled.
    fn run(self, is_cancelled: &AtomicBool) -> Option<Rows> {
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
            let order = sorted(&rows.table, self.sort, &*self.names, &cancelled)?;
            rows.sorted = Arc::new(order);
            rows.sort = self.sort;
        }
        rows.visible = Arc::new(visible(
            &rows.table,
            &rows.sorted,
            &self.filter,
            self.show_hidden,
            &cancelled,
        )?);
        Some(rows)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use fm_core::RawEntry;
    use fm_engine::OpenError;
    use fm_testkit::{Answer, FakeSource, Gate, folder};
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
    }

    struct NoDates;
    impl DateText for NoDates {
        fn date(&self, _: i64) -> String {
            String::new()
        }
    }

    struct Test<'a> {
        source: Arc<FakeSource>,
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
            let opened = Arc::new(Opened::default());
            let services = Services {
                lister: Lister::new(source.clone()),
                names: Arc::new(ByUnit),
                opener: opened.clone(),
                dates: Arc::new(NoDates),
            };
            let browser = cx.new(|cx| Browser::new(services, folder(r"C:\"), cx));
            Self {
                source,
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
                        if browser.selected() == Some(position) {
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
        test.act(|browser, cx| browser.open_selected(cx));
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
        test.act(|browser, cx| browser.open_selected(cx));
        test.cx.run_until_parked();
        assert!(test.opened.0.lock().unwrap().is_empty());

        test.select("a.txt");
        test.act(|browser, cx| browser.open_selected(cx));
        test.cx.run_until_parked();
        assert_eq!(*test.opened.0.lock().unwrap(), [PathBuf::from(r"C:\a.txt")]);
        assert_eq!(test.location(), folder(r"C:\"));
        test.browser
            .read_with(test.cx, |browser, _| assert_eq!(browser.notice(), None));

        test.select("broken.txt");
        test.act(|browser, cx| browser.open_selected(cx));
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

    #[gpui::test]
    fn moving_in_a_list_without_rows_does_nothing(cx: &mut TestAppContext) {
        let mut test = Test::new(Answer::names(&["a"]), cx);
        test.ready();
        test.act(|browser, cx| browser.set_filter("zzz", cx));
        test.ready();
        for _ in 0..2 {
            test.act(|browser, cx| {
                browser.move_by(1, cx);
                browser.move_by(-10, cx);
                browser.select(0, cx);
                browser.select(usize::MAX, cx);
                browser.jump_to("a", true, cx);
                browser.open_selected(cx);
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
        test.act(|browser, cx| browser.move_by(1, cx));
        assert_eq!(test.shown(), ["[a]", "b", "c"]);
        test.act(|browser, cx| browser.move_by(-5, cx));
        assert_eq!(test.shown(), ["[a]", "b", "c"]);
        test.act(|browser, cx| browser.move_by(1, cx));
        assert_eq!(test.shown(), ["a", "[b]", "c"]);
        test.act(|browser, cx| browser.move_by(isize::MAX, cx));
        assert_eq!(test.shown(), ["a", "b", "[c]"]);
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
                .read_with(test.cx, |browser, _| browser.selected());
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
}
