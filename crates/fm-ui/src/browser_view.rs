use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fm_core::{Entry, Location, Pick, SortBy, check_new_name, numbered};
use fm_engine::icon_key;
use fm_engine::ops::{OpError, Request, Summary};
use gpui::{
    Action, AnyElement, App, Bounds, ClickEvent, Context, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, Hsla, ImageSource, KeyBinding,
    KeyDownEvent, MouseButton, NavigationDirection, Pixels, Point, Render, RenderImage, Role,
    ScrollStrategy, Task, UTF16Selection, UniformListScrollHandle, Window, actions, canvas, div,
    img, prelude::*, px, uniform_list,
};

use crate::browser::{Browser, BrowserEvent, Notice, Row, Services, Status};
use crate::command::Command;
use crate::icon_cache::IconCache;
use crate::menu;
use crate::places::Places;
use crate::search::Searching;
use crate::sidebar::{self, Sidebar};
use crate::text;
use crate::text_input::{self, Changed, TextInput};
use crate::theme::Theme;
use crate::toolbar::Toolbar;
use crate::type_ahead::{BackspaceMeans, TypeAhead, Wanted};
use crate::workspace::{self, Columns};

pub(crate) const ROW_HEIGHT: f32 = 28.0;
/// Between a row and the edges of the list. The names of the columns count with it.
const ROW_MARGIN: f32 = 4.0;
pub(crate) const ICON_SIZE: f32 = 16.0;
const DATE_WIDTH: f32 = 150.0;
const KIND_WIDTH: f32 = 110.0;
const SIZE_WIDTH: f32 = 100.0;

/// Part of Windows 11, so the application brings no images of its own.
pub(crate) const ICONS: &str = "Segoe Fluent Icons";
const ICON_FOLDER: &str = "\u{E8B7}";
const ICON_ASCENDING: &str = "\u{E70E}";
const ICON_DESCENDING: &str = "\u{E70D}";
const ICON_FILE: &str = "\u{E8A5}";
const ICON_DRIVE: &str = "\u{EDA2}";
const ICON_LINK: &str = "\u{E71B}";
const ICON_CLOUD: &str = "\u{E753}";

actions!(
    browser,
    [
        CopyAcross,
        MoveAcross,
        ToggleChosen,
        ChooseAll,
        Open,
        OpenInTab,
        BackspaceInList,
        Back,
        Forward,
        Up,
        Refresh,
        FocusFilter,
        FocusAddress,
        ToggleHidden,
        Escape,
        Submit,
        LeaveForList,
        Rename,
        NewFolder,
        FindBelow,
        OpenPlace,
        ShowPreview,
        ShowMenu,
    ]
);

/// Where the keyboard goes in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum To {
    Previous,
    Next,
    PageUp,
    PageDown,
    First,
    Last,
}

actions!(preview, [ClosePreview, PageUpInPreview, PageDownInPreview]);

/// Goes to another row, which changes what is chosen.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = browser, no_json)]
struct Go(To, Pick);

pub fn bind_keys(cx: &mut App) {
    let list = Some("List");
    let window = Some("Browser");
    let input = Some("Browser > TextInput");
    cx.bind_keys([
        KeyBinding::new("f2", Rename, list),
        KeyBinding::new("menu", ShowMenu, list),
        KeyBinding::new("shift-f10", ShowMenu, list),
        KeyBinding::new("ctrl-shift-n", NewFolder, window),
        KeyBinding::new("ctrl-space", ToggleChosen, list),
        KeyBinding::new("ctrl-a", ChooseAll, list),
        KeyBinding::new("enter", Open, list),
        KeyBinding::new("ctrl-enter", OpenInTab, list),
        KeyBinding::new("backspace", BackspaceInList, list),
        KeyBinding::new("shift-backspace", BackspaceInList, list),
        KeyBinding::new("alt-left", Back, window),
        KeyBinding::new("alt-right", Forward, window),
        KeyBinding::new("alt-up", Up, window),
        KeyBinding::new("f5", Refresh, window),
        KeyBinding::new("ctrl-f", FocusFilter, window),
        KeyBinding::new("ctrl-shift-f", FindBelow, window),
        KeyBinding::new("ctrl-shift-enter", OpenPlace, list),
        KeyBinding::new("ctrl-l", FocusAddress, window),
        KeyBinding::new("ctrl-h", ToggleHidden, window),
        KeyBinding::new("escape", Escape, window),
        KeyBinding::new("enter", Submit, input),
        KeyBinding::new("down", LeaveForList, input),
    ]);
    for (key, with_shift, with_ctrl, to) in [
        ("up", "shift-up", "ctrl-up", To::Previous),
        ("down", "shift-down", "ctrl-down", To::Next),
        ("pageup", "shift-pageup", "ctrl-pageup", To::PageUp),
        ("pagedown", "shift-pagedown", "ctrl-pagedown", To::PageDown),
        ("home", "shift-home", "ctrl-home", To::First),
        ("end", "shift-end", "ctrl-end", To::Last),
    ] {
        cx.bind_keys([
            KeyBinding::new(key, Go(to, Pick::Only), list),
            KeyBinding::new(with_shift, Go(to, Pick::Extend), list),
            KeyBinding::new(with_ctrl, Go(to, Pick::Visit), list),
        ]);
    }
    // The list keeps the keyboard under a preview, except for these keys.
    let previewing = Some("List && Previewing");
    cx.bind_keys([
        KeyBinding::new("escape", ClosePreview, previewing),
        KeyBinding::new("pageup", PageUpInPreview, previewing),
        KeyBinding::new("pagedown", PageDownInPreview, previewing),
    ]);
    menu::bind_keys(cx);
    text_input::bind_keys(cx);
}

/// What the window around the panes needs to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserViewEvent {
    /// Another location is shown.
    Moved,
    OpenInTab(Location),
    /// Space was pressed: shows what the keyboard is at, or no longer.
    Preview,
    /// Something is to get the name that a person typed.
    /// [`BrowserView::named`] takes the outcome.
    Name(Request),
    /// A button or a menu of this list was used. The same is to happen as with the key.
    Act(Command),
}

/// An icon, or what stands in for it.
pub(crate) fn picture(
    image: Option<Arc<RenderImage>>,
    symbol: &'static str,
    color: Hsla,
    size: f32,
) -> AnyElement {
    match image {
        Some(image) => img(ImageSource::Render(image))
            .flex_none()
            .size(px(size))
            .into_any_element(),
        None => div()
            .flex_none()
            .w(px(size))
            .font_family(ICONS)
            .text_color(color)
            .child(symbol)
            .into_any_element(),
    }
}

/// What stands in for an icon.
pub(crate) fn symbol(entry: &Entry<'_>) -> &'static str {
    if entry.drive().is_some() {
        ICON_DRIVE
    } else if entry.is_folder() {
        ICON_FOLDER
    } else {
        ICON_FILE
    }
}

/// The parts of a tab that the keyboard can be in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Part {
    #[default]
    List,
    Address,
    Filter,
    Naming,
    Search,
}

/// A name that is being typed, for something that has one or for a new folder.
struct Naming {
    /// The old name.
    renamed: Option<Vec<u16>>,
    folder: PathBuf,
    /// What the field held in the beginning.
    before: String,
    field: Entity<TextInput>,
    /// Why the name was not taken.
    problem: Option<String>,
    /// The drive has not answered yet.
    is_waiting: bool,
}

/// The room for a tab, and what is around it.
#[derive(Clone, Default)]
pub struct Layout {
    pub width: f32,
    /// There is another pane beside it.
    pub is_split: bool,
    /// The person wants to see the list of places.
    pub wants_sidebar: bool,
    /// The person wants to see a preview beside the lists.
    pub wants_preview: bool,
    /// There is a program for archives.
    pub has_archiver: bool,
    /// The list of places, when it is drawn beside this list.
    pub sidebar: Option<Entity<Sidebar>>,
}

/// One tab: address, filter, list and status line.
pub struct BrowserView {
    /// What the list shows: the folder, or what a search in it found.
    pub(crate) browser: Entity<Browser>,
    pub(crate) services: Services,
    pub(crate) searching: Option<Searching>,
    pub(crate) icons: Entity<IconCache>,
    pub(crate) places: Entity<Places>,
    pub(crate) toolbar: Toolbar,
    pub(crate) address: Entity<TextInput>,
    pub(crate) filter: Entity<TextInput>,
    pub(crate) list_focus: FocusHandle,
    pub(crate) scroll: UniformListScrollHandle,
    /// Where the rows on screen begin, and their names.
    pub(crate) seen_from: usize,
    pub(crate) seen_offset: Pixels,
    pub(crate) seen: Vec<Row>,
    typed: TypeAhead,
    /// A Backspace that goes back, unless a letter comes first.
    going_back: Option<Task<()>>,
    naming: Option<Naming>,
    /// Where the keyboard was when the tab was left.
    pub(crate) left_in: Part,
    layout: Layout,
    columns: Columns,
    /// Its rows were given back to save memory, and with them the place in the list.
    has_forgotten: bool,
    /// Something from this list is on screen in a preview.
    is_previewing: bool,
}

impl EventEmitter<BrowserViewEvent> for BrowserView {}

/// How long to wait for that letter. Input methods send both at once.
const LETTER_BEHIND_BACKSPACE: Duration = Duration::from_millis(100);

impl BrowserView {
    pub fn new(
        services: Services,
        icons: Entity<IconCache>,
        places: Entity<Places>,
        start: Location,
        cx: &mut Context<Self>,
    ) -> Self {
        let browser = cx.new(|cx| Browser::new(services.clone(), start, cx));
        let address = cx.new(|cx| TextInput::new(text::ADDRESS, Role::TextInput, cx));
        let filter = cx.new(|cx| TextInput::new(text::FILTER, Role::SearchInput, cx));
        cx.observe(&icons, |_, _, cx| cx.notify()).detach();
        Self::follow_browser(&browser, cx);
        cx.subscribe(&filter, |this, filter, _: &Changed, cx| {
            let text = filter.read(cx).text();
            this.browser
                .update(cx, |browser, cx| browser.set_filter(&text, cx));
        })
        .detach();

        let list_focus = cx.focus_handle();
        let mut view = Self {
            browser,
            services,
            searching: None,
            icons,
            places,
            toolbar: Toolbar::default(),
            address,
            filter,
            list_focus,
            scroll: UniformListScrollHandle::new(),
            seen_from: 0,
            seen_offset: px(0.0),
            seen: Vec::new(),
            typed: TypeAhead::default(),
            going_back: None,
            naming: None,
            left_in: Part::default(),
            layout: Layout::default(),
            columns: workspace::columns(f32::MAX),
            has_forgotten: false,
            is_previewing: false,
        };
        view.moved(cx);
        view
    }

    pub(crate) fn follow_browser(browser: &Entity<Browser>, cx: &mut Context<Self>) {
        cx.observe(browser, |this, _, cx| {
            this.close_outdated_menu(cx);
            cx.notify();
        })
        .detach();
        cx.subscribe(browser, |this, browser, event, cx| {
            // The other one is not on screen.
            if browser != this.browser {
                return;
            }
            match event {
                BrowserEvent::Moved => this.moved(cx),
                BrowserEvent::Reveal => this.reveal_focused(cx),
                BrowserEvent::Refreshed => {
                    this.keep_place(cx);
                    this.see_whether_named_is_there(cx);
                }
                BrowserEvent::Leave(to) => this.leave_results(to.clone(), cx),
            }
        })
        .detach();
    }

    /// Brings everything around the list in line with a new location.
    fn moved(&mut self, cx: &mut Context<Self>) {
        self.typed = TypeAhead::default();
        self.going_back = None;
        self.stop_naming();
        self.stop_searching(cx);
        self.show_address(cx);
        self.filter.update(cx, |filter, cx| filter.set_text("", cx));
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.emit(BrowserViewEvent::Moved);
    }

    pub fn location<'a>(&self, cx: &'a App) -> &'a Location {
        self.browser.read(cx).location()
    }

    /// Gives this tab the keyboard, where it was before.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let part = match self.left_in {
            Part::List => self.list_focus.clone(),
            Part::Address => self.address.focus_handle(cx),
            Part::Filter => self.filter.focus_handle(cx),
            Part::Naming => match &self.naming {
                Some(naming) => naming.field.focus_handle(cx),
                None => self.list_focus.clone(),
            },
            Part::Search => match &self.searching {
                Some(searching) => searching.field.focus_handle(cx),
                None => self.list_focus.clone(),
            },
        };
        window.focus(&part, cx);
        cx.notify();
    }

    /// Remembers where the keyboard is, before it goes elsewhere.
    pub fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
        self.left_in = if self.address.focus_handle(cx).is_focused(window) {
            Part::Address
        } else if self.filter.focus_handle(cx).is_focused(window) {
            Part::Filter
        } else if self.is_naming(window, cx) {
            Part::Naming
        } else if self.is_in_search(window, cx) {
            Part::Search
        } else {
            Part::List
        };
        // The letter that a Backspace waits for would go elsewhere now.
        self.typed = TypeAhead::default();
        self.going_back = None;
    }

    pub fn set_visible(&mut self, is_visible: bool, cx: &mut Context<Self>) {
        self.browser
            .update(cx, |browser, cx| browser.set_visible(is_visible, cx));
        if !is_visible {
            self.want_no_icons(cx);
        }
    }

    fn want_no_icons(&self, cx: &mut Context<Self>) {
        let who = cx.entity_id();
        self.icons.update(cx, |icons, _| icons.leave(who));
    }

    /// Ends all work for this tab, which will not be shown again.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.browser.update(cx, |browser, _| browser.close());
        if let Some(folder) = self.searching.take().and_then(|search| search.folder) {
            folder.browser.update(cx, |browser, _| browser.close());
        }
        self.want_no_icons(cx);
    }

    /// Gives back the memory of a tab that is out of sight, if nothing is under way there.
    pub fn forget_rows(&mut self, cx: &mut Context<Self>) {
        self.has_forgotten |= self.browser.update(cx, |browser, _| browser.forget_rows());
    }

    /// Leaves out what has no room. Called for each frame before this is drawn.
    pub fn set_layout(&mut self, layout: Layout) {
        let places = layout.sidebar.as_ref().map_or(0.0, |_| sidebar::WIDTH);
        self.columns = workspace::columns(layout.width - places);
        self.layout = layout;
    }

    pub(crate) fn width(&self) -> f32 {
        self.layout.width
    }

    pub(crate) fn is_split(&self) -> bool {
        self.layout.is_split
    }

    pub(crate) fn wants_sidebar(&self) -> bool {
        self.layout.wants_sidebar
    }

    pub(crate) fn wants_preview(&self) -> bool {
        self.layout.wants_preview
    }

    pub(crate) fn has_archiver(&self) -> bool {
        self.layout.has_archiver
    }

    /// Goes to a place from outside of the list, and gives the list the keyboard.
    pub fn go_to(&mut self, at: Location, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_list(window, cx);
        self.browser.update(cx, |browser, cx| browser.go(at, cx));
    }

    /// Lets the person type the name of another computer.
    pub fn type_network(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.address.update(cx, |address, cx| {
            address.set_text(r"\\", cx);
            address.focus_part(2..2, window, cx);
        });
        cx.notify();
    }

    pub fn set_previewing(&mut self, is_previewing: bool, cx: &mut Context<Self>) {
        self.is_previewing = is_previewing;
        cx.notify();
    }

    /// Space is a letter of a name while one is typed, and otherwise asks for a preview.
    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let is_space = event.keystroke.key == "space" && !event.keystroke.modifiers.modified();
        if !is_space || self.typed.is_typing(cx.background_executor().now()) {
            return;
        }
        cx.stop_propagation();
        if !event.is_held {
            cx.emit(BrowserViewEvent::Preview);
        }
    }

    fn open_in_tab(&mut self, position: usize, cx: &mut Context<Self>) -> bool {
        let browser = self.browser.read(cx);
        let folder = browser
            .entry(position)
            .filter(Entry::is_folder)
            .and_then(|_| browser.target_of(position));
        let is_folder = folder.is_some();
        if let Some(folder) = folder {
            cx.emit(BrowserViewEvent::OpenInTab(folder));
        }
        is_folder
    }

    pub(crate) fn show_address(&mut self, cx: &mut Context<Self>) {
        let path = self.browser.read(cx).location().path();
        let path = path.map_or_else(String::new, |path| path.display().to_string());
        self.address
            .update(cx, |address, cx| address.set_text(path, cx));
    }

    fn reveal_focused(&mut self, cx: &mut Context<Self>) {
        if let Some(position) = self.browser.read(cx).focused() {
            self.scroll
                .scroll_to_item(position, ScrollStrategy::Nearest);
        }
    }

    /// Keeps the rows on screen where they are when others came or went above them.
    fn keep_place(&mut self, cx: &mut Context<Self>) {
        /// Rows tried, in case the first ones are gone. Each takes a look at all names.
        const TRIES: usize = 8;
        let handle = self.scroll.0.borrow().base_handle.clone();
        let mut offset = handle.offset();
        if std::mem::take(&mut self.has_forgotten) {
            offset.y = self.seen_offset;
        }
        if offset.y >= px(0.0) {
            // At the top one wants to see what is new there.
            return;
        }
        let browser = self.browser.read(cx);
        let found = self
            .seen
            .iter()
            .take(TRIES)
            .enumerate()
            .find_map(|(ix, row)| Some((ix, browser.position_of(row)?)));
        if let Some((ix, now)) = found {
            let before = self.seen_from + ix;
            offset.y -= px((now as f32 - before as f32) * ROW_HEIGHT);
            handle.set_offset(offset);
            // Nothing may be drawn before the next refresh, as in a minimized window.
            self.seen_from = now.saturating_sub(ix);
            self.seen_offset = offset.y;
        }
    }

    /// Puts another list in the place of this one, `offset` down from its top. Gives back how far
    /// down the list was before.
    pub(crate) fn scroll_to(&mut self, from: usize, offset: Pixels, seen: Vec<Row>) -> Pixels {
        let handle = self.scroll.0.borrow().base_handle.clone();
        let mut place = handle.offset();
        let before = std::mem::replace(&mut place.y, offset);
        handle.set_offset(place);
        self.seen_from = from;
        self.seen_offset = offset;
        self.seen = seen;
        before
    }

    /// Rows that fit on one page, less one to keep the place.
    fn page(&self) -> isize {
        let height = self.scroll.0.borrow().base_handle.bounds().size.height;
        ((height / px(ROW_HEIGHT)) as isize - 1).max(1)
    }

    fn move_by(&mut self, rows: isize, how: Pick, cx: &mut Context<Self>) {
        self.browser
            .update(cx, |browser, cx| browser.move_by(rows, how, cx));
    }

    fn go(&mut self, to: To, how: Pick, cx: &mut Context<Self>) {
        match to {
            To::Previous => self.move_by(-1, how, cx),
            To::Next => self.move_by(1, how, cx),
            To::PageUp => self.move_by(-self.page(), how, cx),
            To::PageDown => self.move_by(self.page(), how, cx),
            To::First => self
                .browser
                .update(cx, |browser, cx| browser.pick(0, how, cx)),
            To::Last => self
                .browser
                .update(cx, |browser, cx| browser.pick(usize::MAX, how, cx)),
        }
    }

    /// Goes back to the list, where a half-typed address is of no use any more.
    pub(crate) fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.list_focus, cx);
        self.stop_naming();
        self.show_address(cx);
        cx.notify();
    }

    fn backspace_in_list(&mut self, _: &BackspaceInList, _: &mut Window, cx: &mut Context<Self>) {
        match self.typed.pop(cx.background_executor().now()) {
            BackspaceMeans::Edit => {}
            BackspaceMeans::Back => self.browser.update(cx, Browser::back),
            BackspaceMeans::BackUnlessTyping => {
                let no_letter = cx.background_executor().timer(LETTER_BEHIND_BACKSPACE);
                self.going_back = Some(cx.spawn(async move |this, cx| {
                    no_letter.await;
                    // Fails only when the window is gone.
                    let _ = this.update(cx, |this, cx| {
                        this.browser.update(cx, Browser::back);
                    });
                }));
            }
        }
    }

    /// Takes back one thing: a half-typed address, else the filter.
    fn escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.naming.is_some() {
            self.focus_list(window, cx);
            return;
        }
        let is_in_address = self.address.focus_handle(cx).is_focused(window);
        self.browser.update(cx, Browser::clear_notice);
        if !is_in_address && self.searching.is_some() {
            self.stop_searching(cx);
        } else if !is_in_address {
            self.filter.update(cx, |filter, cx| filter.set_text("", cx));
            self.browser
                .update(cx, |browser, cx| browser.set_filter("", cx));
        }
        self.focus_list(window, cx);
    }

    /// Enter in one of the text fields.
    fn submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_naming(window, cx) {
            self.submit_name(window, cx);
        } else if self.is_in_search(window, cx) {
            self.search_now(cx);
            self.leave_for_list(&LeaveForList, window, cx);
        } else if self.address.focus_handle(cx).is_focused(window) {
            let path = self.address.read(cx).text();
            let is_path = self
                .browser
                .update(cx, |browser, cx| browser.go_to_text(&path, cx));
            if is_path {
                self.focus_list(window, cx);
            }
        } else {
            self.leave_for_list(&LeaveForList, window, cx);
        }
    }

    #[cfg(test)]
    pub fn name_field_for_tests(&self) -> Option<Entity<TextInput>> {
        Some(self.naming.as_ref()?.field.clone())
    }

    /// What is marked in the field for a name, all it holds, and what is wrong with it.
    #[cfg(test)]
    pub fn naming_for_tests(&self, cx: &App) -> Option<(String, String, Option<String>)> {
        let naming = self.naming.as_ref()?;
        let field = naming.field.read(cx);
        let marked = field.selected().to_owned();
        Some((marked, field.text().to_string(), naming.problem.clone()))
    }

    /// How many rows have gone out at the top.
    #[cfg(test)]
    pub fn first_row_for_tests(&self) -> usize {
        let offset = self.scroll.0.borrow().base_handle.offset().y;
        (-offset / px(ROW_HEIGHT)) as usize
    }

    /// Whether the keyboard is in the field for a new name.
    fn is_naming(&self, window: &Window, cx: &App) -> bool {
        let field = self.naming.as_ref().map(|naming| &naming.field);
        field.is_some_and(|field| field.focus_handle(cx).is_focused(window))
    }

    /// Closes the field for a name. If that has the keyboard, the list gets it.
    pub(crate) fn stop_naming(&mut self) {
        if self.naming.take().is_some() {
            self.left_in = Part::List;
        }
    }

    fn rename(&mut self, _: &Rename, window: &mut Window, cx: &mut Context<Self>) {
        let browser = self.browser.read(cx);
        let row = browser.focused().filter(|&row| browser.is_chosen(row));
        let (Some(entry), Some(place)) = (
            row.and_then(|row| browser.entry(row)),
            row.and_then(|row| browser.place_of(row)),
        ) else {
            return;
        };
        let name = entry.display_name();
        let end = match String::from_utf16_lossy(entry.extension()).len() {
            0 => name.len(),
            extension => name.len() - extension - 1,
        };
        let old = entry.name().to_vec();
        let folder = place.path().map(PathBuf::from).ok_or(Notice::NoFolder);
        self.start_naming(folder, Some(old), name, end, window, cx);
    }

    fn new_folder(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        let browser = self.browser.read(cx);
        let folder = browser.folder_for_new().map(PathBuf::from);
        let has = |name: &[u16]| {
            let folder = folder.as_ref();
            folder.is_ok_and(|folder| browser.has(folder, name))
        };
        let plain: Vec<u16> = text::NEW_FOLDER_NAME.encode_utf16().collect();
        let mut names = (2..).map(|n| numbered(&plain, n, true));
        let name = if has(&plain) {
            names.find(|name| !has(name)).unwrap_or(plain)
        } else {
            plain
        };
        let name = String::from_utf16_lossy(&name);
        let end = name.len();
        self.start_naming(folder, None, name, end, window, cx);
    }

    fn start_naming(
        &mut self,
        folder: Result<PathBuf, Notice>,
        renamed: Option<Vec<u16>>,
        before: String,
        marked: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = match folder {
            Ok(folder) => folder,
            Err(notice) => {
                self.browser
                    .update(cx, |browser, cx| browser.show_notice(notice, cx));
                return;
            }
        };
        self.browser.update(cx, Browser::clear_notice);
        let label = if renamed.is_some() {
            text::new_name_of(&before)
        } else {
            text::NEW_FOLDER.to_owned()
        };
        let field = cx.new(|cx| {
            let mut field = TextInput::new(label, Role::TextInput, cx);
            field.set_text(before.clone(), cx);
            field.focus_part(0..marked, window, cx);
            field
        });
        // What was wrong is being corrected.
        cx.subscribe(&field, |this, field, _: &Changed, cx| {
            if let Some(naming) = &mut this.naming
                && naming.field == field
            {
                naming.problem = None;
                cx.notify();
            }
        })
        .detach();
        self.naming = Some(Naming {
            renamed,
            folder,
            before,
            field,
            problem: None,
            is_waiting: false,
        });
        cx.notify();
    }

    fn submit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(naming) = &mut self.naming else {
            return;
        };
        let is_composing = naming
            .field
            .update(cx, |field, cx| field.end_composition(cx));
        if is_composing || naming.is_waiting {
            return;
        }
        let name = naming.field.read(cx).text();
        if naming.renamed.is_some() && *name == naming.before {
            self.focus_list(window, cx);
            return;
        }
        let units: Vec<u16> = name.encode_utf16().collect();
        if let Err(error) = check_new_name(&units) {
            naming.problem = Some(text::name_error(error).to_owned());
            cx.notify();
            return;
        }
        naming.problem = None;
        naming.is_waiting = true;
        let name = name.to_string().into();
        let folder = Location::Folder(naming.folder.clone());
        let request = match (
            &naming.renamed,
            folder.child(naming.renamed.as_deref().unwrap_or(&[])),
        ) {
            (Some(_), Location::Folder(item)) => Request::Rename { item, name },
            _ => Request::NewFolder {
                parent: naming.folder.clone(),
                name,
            },
        };
        cx.emit(BrowserViewEvent::Name(request));
        cx.notify();
    }

    /// Takes in what became of a name that was asked for.
    pub fn named(
        &mut self,
        request: &Request,
        summary: &Summary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let error = summary.failed.first().map(|failure| failure.error);
        let error = error.or(summary.added.is_empty().then_some(OpError::Stopped));
        let (Request::Rename { name, .. } | Request::NewFolder { name, .. }) = request else {
            return;
        };
        let name = name.to_string_lossy().into_owned();
        let Some(naming) = self.naming.as_mut().filter(|naming| naming.is_waiting) else {
            if let Some(error) = error {
                self.browser.update(cx, |browser, cx| {
                    browser.show_notice(Notice::NotNamed { name, error }, cx);
                });
            }
            return;
        };
        naming.is_waiting = false;
        match error {
            None => {
                if self.is_naming(window, cx) {
                    self.focus_list(window, cx);
                } else {
                    self.stop_naming();
                }
                if let [path] = summary.added.as_slice()
                    && let Some(folder) = path.parent()
                {
                    let names = HashSet::from([Location::Folder(path.clone()).name()]);
                    self.browser.update(cx, |browser, cx| {
                        browser.choose_names(folder.to_owned(), names, cx);
                    });
                }
            }
            Some(error) => naming.problem = Some(text::op_error(error)),
        }
        cx.notify();
    }

    /// Closes the field when what should get the name is gone.
    fn see_whether_named_is_there(&mut self, cx: &mut Context<Self>) {
        let Some(naming) = &self.naming else {
            return;
        };
        let browser = self.browser.read(cx);
        let old = naming.renamed.as_deref();
        // While it gets its new name, it does not have the old one any more.
        if naming.is_waiting || old.is_none_or(|old| browser.has(&naming.folder, old)) {
            return;
        }
        let name = naming.before.clone();
        self.stop_naming();
        self.browser.update(cx, |browser, cx| {
            browser.show_notice(Notice::Gone { name }, cx);
        });
    }

    /// The field for a name, above the list so that no scrolling and no refresh moves it.
    fn name_field(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let naming = self.naming.as_ref()?;
        let theme = Theme::of(cx);
        let label = match naming.renamed {
            Some(_) => text::new_name_of(&naming.before),
            None => text::NEW_FOLDER.to_owned(),
        };
        let (line, color) = match &naming.problem {
            Some(problem) => (problem.clone(), theme.error),
            None => (text::NAMING_HINT.to_owned(), theme.muted),
        };
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .bg(theme.bar)
                .border_b_1()
                .border_color(theme.border)
                .child(div().truncate().child(label))
                .child(naming.field.clone())
                .child(
                    div()
                        .id("naming")
                        .role(Role::Status)
                        .aria_label(line.clone())
                        .text_color(color)
                        .child(line),
                ),
        )
    }

    fn leave_for_list(&mut self, _: &LeaveForList, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_naming(window, cx) {
            return;
        }
        self.focus_list(window, cx);
        self.browser.update(cx, |browser, cx| {
            if !browser.has_chosen() {
                browser.select(browser.focused().unwrap_or(0), cx);
            }
        });
    }

    fn jump(&mut self, wanted: Option<Wanted>, cx: &mut Context<Self>) {
        self.going_back = None;
        if let Some(wanted) = wanted {
            self.browser.update(cx, |browser, cx| {
                browser.jump_to(&wanted.text, wanted.is_next, cx);
            });
        }
    }

    fn column(&self, by: SortBy, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let theme = Theme::of(cx);
        let sort = self.browser.read(cx).sort();
        let name = text::column(by);
        let (arrow, order) = match (sort.by == by, sort.descending) {
            (false, _) => ("", ""),
            (true, false) => (ICON_ASCENDING, ", đang xếp tăng dần"),
            (true, true) => (ICON_DESCENDING, ", đang xếp giảm dần"),
        };
        div()
            .id(name)
            .role(Role::Button)
            .aria_label(format!("Sắp xếp theo {name}{order}"))
            .relative()
            .h_full()
            .flex()
            .items_center()
            .hover(|column| column.bg(theme.hovered))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.browser
                    .update(cx, |browser, cx| browser.sort_by(by, cx));
            }))
            .child(name)
            // Above the name, so that no name moves when the order changes.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .flex()
                    .justify_center()
                    .font_family(ICONS)
                    .text_size(px(8.0))
                    .line_height(px(8.0))
                    .child(arrow),
            )
            .when(by != SortBy::Name, |column| {
                column.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(-7.0))
                        .w(px(1.0))
                        .h_full()
                        .bg(theme.border),
                )
            })
    }

    fn columns(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx);
        div()
            .flex()
            .flex_none()
            .h(px(ROW_HEIGHT))
            .px_3()
            .text_color(theme.muted)
            .child(self.column(SortBy::Name, cx).flex_1())
            .when(self.shows_results(), |bar| {
                bar.child(self.column(SortBy::Folder, cx).flex_1())
            })
            .when(self.columns.modified, |bar| {
                bar.child(self.column(SortBy::Modified, cx).w(px(DATE_WIDTH)))
            })
            .when(self.columns.kind, |bar| {
                bar.child(self.column(SortBy::Kind, cx).w(px(KIND_WIDTH)))
            })
            .child(
                self.column(SortBy::Size, cx)
                    .w(px(SIZE_WIDTH))
                    .justify_end(),
            )
    }

    /// What a row is called: a drive the way it is in the list of places.
    pub(crate) fn row_name(&self, position: usize, cx: &App) -> Option<String> {
        let browser = self.browser.read(cx);
        let entry = browser.entry(position)?;
        let places = self.places.read(cx);
        let given = (browser.place_of(position)? == Location::Drives)
            .then(|| places.given_name(&Location::Drives.child(entry.name())))
            .flatten();
        Some(given.map_or_else(|| entry.display_name(), str::to_owned))
    }

    fn row(
        &self,
        position: usize,
        is_focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let theme = Theme::of(cx);
        let browser = self.browser.read(cx);
        let entry = browser.entry(position)?;
        let count = browser.len();
        let is_chosen = browser.is_chosen(position);
        let is_here = browser.focused() == Some(position);
        let name = self.row_name(position, cx)?;
        let kind = text::kind(&entry);
        let mark = text::mark(&entry);
        let date = browser.date(entry.modified());
        let size = if entry.is_folder() {
            String::new()
        } else {
            text::size(entry.size())
        };
        let mut label = format!("{name}, {kind}");
        if let Some(mark) = mark {
            label.push_str(", ");
            label.push_str(mark);
        }
        let folder = browser.searched().and_then(|_| browser.found_in(position));
        if let Some(folder) = folder.as_ref().filter(|folder| !folder.is_empty()) {
            label.push_str(&text::found_in(folder));
        }
        label.push_str(&format!(", {} trong {count}", position + 1));
        let icon = self
            .icons
            .read(cx)
            .find(&icon_key(&browser.place_of(position)?, &entry));
        let symbol = symbol(&entry);
        let mark_icon = if entry.is_link() {
            Some(ICON_LINK)
        } else if entry.is_cloud_only() {
            Some(ICON_CLOUD)
        } else {
            None
        };
        let icon_color = if entry.is_folder() {
            theme.folder
        } else {
            theme.muted
        };
        let is_dimmed = entry.is_hidden();

        let cell = |width: f32, text: String| {
            div()
                .w(px(width))
                .flex_none()
                .truncate()
                .text_color(theme.muted)
                .child(text)
        };
        let row = div()
            .id(position)
            .debug_selector(|| format!("row {position}"))
            .role(Role::ListItem)
            .aria_label(label)
            .aria_position_in_set(position + 1)
            .aria_size_of_set(count)
            .aria_selected(is_chosen)
            .when(is_here, |row| row.aria_active_descendant())
            .h_full()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .px(px(12.0 - ROW_MARGIN))
            .rounded(px(4.0))
            .when(is_chosen, |row| {
                row.bg(if is_focused {
                    theme.selected
                } else {
                    theme.selected_inactive
                })
            })
            .when(!is_chosen, |row| row.hover(|row| row.bg(theme.hovered)))
            // Without a color of its own, one has to see where the keyboard is.
            .when(is_here && is_focused && !is_chosen, |row| {
                row.border_1().border_color(theme.accent)
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.focus_list(window, cx);
                this.browser.update(cx, |browser, cx| {
                    // The first click selected the row; a list that changed in between
                    // must not open something else.
                    let held = event.modifiers();
                    let how = match (held.shift, held.control) {
                        (true, _) => Pick::Extend,
                        (false, true) => Pick::Toggle,
                        (false, false) => Pick::Only,
                    };
                    if how == Pick::Only
                        && event.click_count() == 2
                        && browser.focused() == Some(position)
                    {
                        browser.open_focused(cx);
                    } else {
                        browser.pick(position, how, cx);
                    }
                });
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, _, cx| {
                    this.open_in_tab(position, cx);
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pr_3()
                    .when(is_dimmed, |cell| cell.opacity(0.6))
                    .child(picture(icon, symbol, icon_color, ICON_SIZE))
                    .child(div().min_w_0().truncate().child(name))
                    .children(mark_icon.map(|icon| {
                        div()
                            .flex_none()
                            .font_family(ICONS)
                            .text_size(px(11.0))
                            .text_color(theme.muted)
                            .child(icon)
                    })),
            )
            .children(folder.map(|folder| {
                div()
                    .flex_1()
                    .min_w_0()
                    .pr_3()
                    .truncate()
                    .text_color(theme.muted)
                    .child(folder)
            }))
            .when(self.columns.modified, |row| {
                row.child(cell(DATE_WIDTH, date))
            })
            .when(self.columns.kind, |row| row.child(cell(KIND_WIDTH, kind)))
            .child(cell(SIZE_WIDTH, size).text_right());
        let row = div()
            .h(px(ROW_HEIGHT))
            .w_full()
            .flex()
            .px(px(ROW_MARGIN))
            .child(row);
        Some(row)
    }

    fn list(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx);
        // A menu about the chosen rows does not make them pale.
        let is_focused = self.list_focus.is_focused(window) || self.toolbar.has_menu();
        let browser = self.browser.read(cx);
        let len = browser.len();
        let message = match browser.status() {
            _ if len > 0 => None,
            Status::Failed(error) | Status::Outdated(error) => {
                Some((text::list_error(error), theme.error))
            }
            Status::Ready if browser.is_filtered() => {
                Some((text::NO_MATCH.to_owned(), theme.muted))
            }
            Status::Ready if browser.searched().is_some() => {
                Some((text::NOTHING_FOUND.to_owned(), theme.muted))
            }
            Status::Ready => Some((text::EMPTY.to_owned(), theme.muted)),
            Status::Loading | Status::Slow => None,
        };
        let rows = uniform_list(
            "rows",
            len,
            cx.processor(move |this, range: Range<usize>, window, cx| {
                let browser = this.browser.read(cx);
                this.seen_from = range.start;
                this.seen_offset = this.scroll.0.borrow().base_handle.offset().y;
                this.seen = range
                    .clone()
                    .filter_map(|position| browser.row(position))
                    .collect();
                let keys: Vec<_> = range
                    .clone()
                    .filter_map(|position| {
                        let entry = browser.entry(position)?;
                        Some(icon_key(&browser.place_of(position)?, &entry))
                    })
                    .collect();
                let size = (ICON_SIZE * window.scale_factor()).round() as u32;
                let who = cx.entity_id();
                this.icons
                    .update(cx, |icons, cx| icons.show(who, &keys, size, cx));
                range
                    .filter_map(|position| this.row(position, is_focused, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        // Typed letters arrive here the way they do in a text field, input methods included.
        let view = cx.entity();
        let focus = self.list_focus.clone();
        let letters = canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, view), cx);
            },
        )
        .absolute()
        .size_full();

        div()
            .id("list")
            .role(Role::List)
            .aria_label(text::FILES)
            .key_context(if self.is_previewing {
                "List Previewing"
            } else {
                "List"
            })
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|this, go: &Go, _, cx| this.go(go.0, go.1, cx)))
            .on_action(cx.listener(|this, _: &ToggleChosen, _, cx| {
                this.browser.update(cx, |browser, cx| {
                    if let Some(position) = browser.focused() {
                        browser.pick(position, Pick::Toggle, cx);
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &ChooseAll, _, cx| {
                this.browser.update(cx, Browser::choose_all);
            }))
            .on_action(cx.listener(|this, _: &Open, _, cx| {
                this.browser.update(cx, Browser::open_focused);
            }))
            .on_action(cx.listener(|this, _: &OpenInTab, _, cx| {
                let selected = this.browser.read(cx).focused();
                if !selected.is_some_and(|position| this.open_in_tab(position, cx)) {
                    this.browser.update(cx, Browser::open_focused);
                }
            }))
            .on_action(cx.listener(Self::backspace_in_list))
            .on_action(cx.listener(|this, _: &ShowMenu, window, cx| {
                this.menu_by_key(window, cx);
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::right_click))
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                // Letting go of the space bar counts as a click too, and has no place.
                if !matches!(event, ClickEvent::Mouse(_)) {
                    return;
                }
                // Beside the rows it is about none of them.
                if this.row_at(event.position(), cx).is_none() {
                    this.focus_list(window, cx);
                    this.browser.update(cx, Browser::choose_none);
                }
            }))
            .relative()
            .flex_1()
            .min_h_0()
            .child(letters)
            .child(rows)
            .children(message.map(|(message, color)| {
                div()
                    .id("message")
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .absolute()
                    .top_8()
                    .w_full()
                    .flex()
                    .justify_center()
                    .text_color(color)
                    .child(message)
            }))
    }

    fn status_line(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx);
        let browser = self.browser.read(cx);
        let (line, color) = match browser.notice() {
            Some(notice) => (text::notice(notice), theme.error),
            None => {
                let counts = text::Counts {
                    shown: browser.len(),
                    total: browser.total(),
                    hidden: browser.hidden(),
                    is_filtered: browser.is_filtered(),
                    chosen: browser.chosen_total(),
                };
                let line = match browser.searched() {
                    Some(searched) => text::search_status(browser.status(), counts, searched),
                    None => text::status(browser.status(), counts),
                };
                (line, theme.muted)
            }
        };
        div()
            .id("status")
            .role(Role::Status)
            .aria_label(line.clone())
            .flex_none()
            .h(px(ROW_HEIGHT))
            .px_3()
            .flex()
            .items_center()
            .truncate()
            .text_color(color)
            .child(line)
    }
}

impl Render for BrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let go = |act: fn(&mut Browser, &mut Context<Browser>)| {
            move |this: &mut Self, cx: &mut Context<Self>| {
                this.browser.update(cx, act);
            }
        };
        let (back, forward) = (go(Browser::back), go(Browser::forward));
        div()
            .key_context("Browser")
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(move |this, _: &Back, _, cx| back(this, cx)))
            .on_action(cx.listener(move |this, _: &Forward, _, cx| forward(this, cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| {
                this.browser.update(cx, Browser::up);
            }))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| {
                this.browser.update(cx, Browser::refresh);
            }))
            .on_action(cx.listener(|this, _: &ToggleHidden, _, cx| {
                this.browser.update(cx, Browser::toggle_hidden);
            }))
            .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                this.filter
                    .update(cx, |filter, cx| filter.focus_all(window, cx));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusAddress, window, cx| {
                this.type_address(window, cx);
            }))
            .on_action(cx.listener(|_, _: &ShowPreview, _, cx| {
                cx.emit(BrowserViewEvent::Preview);
            }))
            .on_action(cx.listener(Self::find_below))
            .on_action(cx.listener(|this, _: &OpenPlace, _, cx| {
                this.browser.update(cx, Browser::open_place);
            }))
            .on_action(cx.listener(Self::escape))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::leave_for_list))
            .on_action(cx.listener(Self::rename))
            .on_action(cx.listener(Self::new_folder))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(move |this, _, _, cx| back(this, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(move |this, _, _, cx| forward(this, cx)),
            )
            .child(self.bar(window, cx))
            .child(self.command_bar(cx))
            .children(self.search_field(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .children(self.layout.sidebar.clone())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(self.columns(cx))
                            .children(self.name_field(cx))
                            .child(self.list(window, cx)),
                    ),
            )
            .child(self.status_line(cx))
            .children(self.menu())
    }
}

/// The list takes typed letters to jump to a name. It holds no text, so it has none to give
/// back to an input method.
impl EntityInputHandler for BrowserView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn set_selected_text_range(&mut self, _: Range<usize>, _: &mut Window, _: &mut Context<Self>) {}

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(0)
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !text.chars().any(char::is_control) {
            let wanted = self.typed.push(text, cx.background_executor().now());
            self.jump(wanted, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wanted = self.typed.set(text, cx.background_executor().now());
        self.jump(wanted, cx);
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn selection_bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        Vec::new()
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Instant;

    use fm_core::Collation;
    use fm_engine::ops::Jobs;
    use fm_engine::{Behind, Change, DateText, Finder, Lister, OpenError, Opener, Watcher};
    use fm_testkit::{
        Answer, FakeClipboard, FakeDisk, FakeIcons, FakePlaces, FakePreview, FakeSound, FakeSource,
        FakeTools, FakeWatch, folder,
    };
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point};

    use super::*;
    use crate::browser::Status;

    struct Plain;
    impl Collation for Plain {
        fn key(&self, name: &[u16], out: &mut Vec<u8>) {
            out.extend(name.iter().flat_map(|unit| unit.to_be_bytes()));
        }
    }
    impl Opener for Plain {
        fn open(&self, _: &Path) -> Result<(), OpenError> {
            Err(OpenError::NoApplication)
        }

        fn follow(&self, _: &Path) -> Result<Behind, OpenError> {
            Err(OpenError::DeadLink)
        }
    }
    impl DateText for Plain {
        fn date(&self, _: i64) -> String {
            "1/2/2026".to_owned()
        }
    }

    struct Test<'a> {
        source: Arc<FakeSource>,
        watch: Arc<FakeWatch>,
        icons: Arc<FakeIcons>,
        view: Entity<BrowserView>,
        cx: &'a mut VisualTestContext,
    }

    impl<'a> Test<'a> {
        fn new(cx: &'a mut TestAppContext) -> Self {
            cx.executor().allow_parking();
            cx.update(bind_keys);
            let source = Arc::new(FakeSource::default());
            source.set(
                r"C:\",
                Answer::names(&["Ảnh\\", "bảng.txt", "báo cáo.txt", "z"]),
            );
            source.set(r"C:\Ảnh", Answer::names(&["1.jpg"]));
            let watch = Arc::new(FakeWatch::default());
            let icons = Arc::new(FakeIcons::default());
            let services = Services {
                lister: Lister::new(source.clone()),
                finder: Finder::new(source.clone()),
                watcher: Watcher::new(watch.clone()),
                names: Arc::new(Plain),
                opener: Arc::new(Plain),
                dates: Arc::new(Plain),
                icons: icons.clone(),
                jobs: Jobs::new(Arc::new(FakeDisk::new()), Arc::new(FakeDisk::new())),
                clipboard: Arc::new(FakeClipboard::default()),
                previews: Arc::new(FakePreview::default()),
                sounds: Arc::new(FakeSound::default()),
                tools: Arc::new(FakeTools::new(false)),
                places: Arc::new(FakePlaces::default()),
            };
            let (view, cx) = cx.add_window_view(|window, cx| {
                let icons = cx.new(|cx| IconCache::new(Arc::clone(&services.icons), cx));
                let source = Arc::clone(&services.places);
                let places = cx.new(|cx| Places::new(source, &services.watcher, cx));
                let mut view = BrowserView::new(services, icons, places, folder(r"C:\"), cx);
                view.focus(window, cx);
                view
            });
            let mut test = Self {
                source,
                watch,
                icons,
                view,
                cx,
            };
            test.ready();
            test
        }

        fn ready(&mut self) {
            let start = Instant::now();
            loop {
                self.cx.run_until_parked();
                let status = self.read(|view, cx| view.browser.read(cx).status());
                if status == Status::Ready {
                    return;
                }
                assert!(start.elapsed() < Duration::from_secs(5), "{status:?}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn read<R>(&mut self, read: impl FnOnce(&BrowserView, &App) -> R) -> R {
            self.view.read_with(self.cx, read)
        }

        fn keys(&mut self, keys: &str) {
            self.cx.simulate_keystrokes(keys);
            self.ready();
        }

        fn focused(&mut self) -> Option<String> {
            self.read(|view, cx| {
                let browser = view.browser.read(cx);
                Some(browser.entry(browser.focused()?)?.display_name())
            })
        }

        fn chosen(&mut self) -> Vec<usize> {
            self.read(|view, cx| {
                let browser = view.browser.read(cx);
                (0..browser.len())
                    .filter(|&position| browser.is_chosen(position))
                    .collect()
            })
        }

        fn names(&mut self) -> Vec<String> {
            self.read(|view, cx| {
                let browser = view.browser.read(cx);
                (0..browser.len())
                    .map(|position| browser.entry(position).unwrap().display_name())
                    .collect()
            })
        }

        fn address(&mut self) -> String {
            self.read(|view, cx| view.address.read(cx).text().to_string())
        }
    }

    #[gpui::test]
    fn the_keyboard_moves_and_opens(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        assert_eq!(test.names(), ["Ảnh", "báo cáo.txt", "bảng.txt", "z"]);
        test.keys("down");
        assert_eq!(test.focused().as_deref(), Some("Ảnh"));
        test.keys("end");
        assert_eq!(test.focused().as_deref(), Some("z"));
        test.keys("home enter");
        assert_eq!(test.names(), ["1.jpg"]);
        assert_eq!(test.address(), r"C:\Ảnh");

        test.keys("alt-up");
        assert_eq!(test.focused().as_deref(), Some("Ảnh"));
        test.keys("alt-left");
        assert_eq!(test.names(), ["1.jpg"]);
        test.keys("alt-right");
        assert_eq!(test.address(), r"C:\");
        test.keys("backspace");
        assert_eq!(test.names(), ["1.jpg"]);
    }

    #[gpui::test]
    fn a_row_keeps_away_from_the_edges(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let list = test.read(|view, _| view.scroll.0.borrow().base_handle.bounds());
        let row = test.cx.debug_bounds("row 1").expect("the row is shown");
        assert_eq!(row.left(), list.left() + px(ROW_MARGIN));
        assert_eq!(row.right(), list.right() - px(ROW_MARGIN));
        // Rows touch: between two of them there is nothing to click.
        assert_eq!(row.top(), list.top() + px(ROW_HEIGHT));
        assert_eq!(row.size.height, px(ROW_HEIGHT));
    }

    #[gpui::test]
    fn several_rows_can_be_chosen(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        for (keys, chosen) in [
            ("home shift-down", vec![0, 1]),
            ("shift-end", vec![0, 1, 2, 3]),
            ("shift-up", vec![0, 1, 2]),
            ("ctrl-down", vec![0, 1, 2]),
            ("ctrl-home ctrl-space", vec![1, 2]),
            ("down", vec![1]),
            ("ctrl-a", vec![0, 1, 2, 3]),
            ("ctrl-f ctrl-a", vec![0, 1, 2, 3]),
        ] {
            test.keys(keys);
            assert_eq!(test.chosen(), chosen, "{keys}");
        }

        let mut click = |row: usize, modifiers: Modifiers| {
            let list = test.read(|view, _| view.scroll.0.borrow().base_handle.bounds());
            let at = list.origin + point(px(40.0), px((row as f32 + 0.5) * ROW_HEIGHT));
            test.cx.simulate_click(at, modifiers);
            test.chosen()
        };
        assert_eq!(click(1, Modifiers::none()), [1]);
        assert_eq!(click(3, Modifiers::control()), [1, 3]);
        assert_eq!(click(1, Modifiers::control()), [3]);
        assert_eq!(click(2, Modifiers::shift()), [1, 2]);
    }

    #[gpui::test]
    fn the_filter_narrows_the_list_until_escape(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.keys("ctrl-f");
        test.cx.simulate_input("ba");
        test.ready();
        assert_eq!(test.names(), ["báo cáo.txt", "bảng.txt"]);

        // Enter goes to the list and the first match.
        test.keys("enter");
        assert_eq!(test.focused().as_deref(), Some("báo cáo.txt"));
        test.keys("escape");
        assert_eq!(test.names().len(), 4);
        assert_eq!(test.focused().as_deref(), Some("báo cáo.txt"));
        assert_eq!(test.read(|view, cx| view.filter.read(cx).text()), "");

        test.keys("ctrl-f");
        test.cx.simulate_input("z");
        test.ready();
        test.keys("escape");
        test.keys("down");
        assert_eq!(test.names().len(), 4);
        assert_eq!(test.focused().as_deref(), Some("bảng.txt"));
    }

    #[gpui::test]
    fn the_filter_does_not_follow_into_another_folder(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.keys("ctrl-f");
        test.cx.simulate_input("anh");
        test.ready();
        test.keys("enter enter");
        assert_eq!(test.names(), ["1.jpg"]);
        assert_eq!(test.read(|view, cx| view.filter.read(cx).text()), "");
    }

    #[gpui::test]
    fn the_address_can_be_typed(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.keys("ctrl-l");
        test.cx.simulate_input("c:/Ảnh");
        test.keys("enter");
        assert_eq!(test.names(), ["1.jpg"]);
        assert_eq!(test.address(), r"C:\Ảnh");

        // The list has the keyboard again.
        test.keys("down");
        assert_eq!(test.focused().as_deref(), Some("1.jpg"));

        // A path that is none stays there to be corrected.
        test.keys("ctrl-l");
        test.cx.simulate_input("docs");
        test.keys("enter");
        assert_eq!(test.address(), "docs");
        test.keys("escape");
        assert_eq!(test.address(), r"C:\Ảnh");
    }

    #[gpui::test]
    fn typing_in_the_list_jumps_to_a_name(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.cx.simulate_input("ban");
        assert_eq!(test.focused().as_deref(), Some("bảng.txt"));
        // While typing, Backspace takes back a letter instead of leaving the folder.
        test.keys("backspace");
        assert_eq!(test.address(), r"C:\");
        assert_eq!(test.focused().as_deref(), Some("bảng.txt"));
    }

    /// UniKey types "dd" as d, Backspace, đ. Its Backspace must not leave the folder, no
    /// matter how long the person thought between the letters.
    #[gpui::test]
    fn an_accent_typed_after_a_pause_stays_in_the_folder(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.keys("home enter alt-up");
        test.cx.simulate_input("ba");
        test.cx.executor().advance_clock(Duration::from_secs(3));
        test.cx.simulate_keystrokes("backspace");
        test.cx.simulate_input("ả");
        test.cx.executor().advance_clock(Duration::from_secs(3));
        test.ready();
        assert_eq!(test.address(), r"C:\");
        assert_eq!(test.focused().as_deref(), Some("bảng.txt"));

        // Without a letter right behind it, Backspace means back.
        test.cx.simulate_keystrokes("backspace");
        test.cx.executor().advance_clock(Duration::from_millis(200));
        test.ready();
        assert_eq!(test.address(), r"C:\Ảnh");
    }

    #[gpui::test]
    fn correcting_the_first_letter_keeps_the_first_match(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source
            .set(r"C:\", Answer::names(&["a", "Đồng A", "Đồng B"]));
        test.keys("f5");
        test.cx.simulate_input("d");
        test.keys("backspace");
        test.cx.simulate_input("đ");
        assert_eq!(test.focused().as_deref(), Some("Đồng A"));

        // The same letter again goes on to the next name.
        test.cx.simulate_input("đ");
        assert_eq!(test.focused().as_deref(), Some("Đồng B"));
    }

    #[gpui::test]
    fn an_address_that_was_not_used_goes_away_with_its_message(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let has_notice = |view: &BrowserView, cx: &App| view.browser.read(cx).notice().is_some();
        test.keys("ctrl-l");
        test.cx.simulate_input("docs");
        test.keys("enter");
        assert!(test.read(has_notice));
        test.keys("escape");
        assert!(!test.read(has_notice));

        test.keys("ctrl-l");
        test.cx.simulate_input("docs");
        test.keys("enter down");
        assert_eq!(test.address(), r"C:\");
        assert!(!test.read(has_notice));
    }

    #[gpui::test]
    fn refresh_and_hidden_have_keys(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"C:\", Answer::names(&["new"]));
        test.keys("f5");
        assert_eq!(test.names(), ["new"]);
        test.keys("ctrl-h");
        assert!(test.read(|view, cx| view.browser.read(cx).shows_hidden()));
    }

    #[gpui::test]
    fn an_empty_list_survives_every_key(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"C:\", Answer::default());
        test.keys("f5");
        test.keys("up down pageup pagedown home end enter a");
        assert_eq!(test.names(), [""; 0]);
        assert_eq!(test.focused(), None);
    }

    #[gpui::test]
    fn rows_stay_in_place_when_files_appear_above(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let mut names: Vec<_> = (0..1000).map(|ix| format!("f{ix:04}")).collect();
        let answer = |names: &[String]| {
            let names: Vec<_> = names.iter().map(String::as_str).collect();
            Answer::names(&names)
        };
        test.source.set(r"C:\", answer(&names));
        test.keys("f5");
        // Half a row down, to see that the offset stays as well.
        let offset = |test: &mut Test<'_>| {
            test.read(|view, _| view.scroll.0.borrow().base_handle.offset().y / px(ROW_HEIGHT))
        };
        test.read(|view, _| {
            let handle = view.scroll.0.borrow().base_handle.clone();
            handle.set_offset(gpui::point(px(0.0), px(-500.5 * ROW_HEIGHT)));
        });
        test.view.update(test.cx, |_, cx| cx.notify());
        test.ready();
        assert!(test.read(|view, cx| view.seen.first() == view.browser.read(cx).row(500).as_ref()));

        names.splice(0..0, ["a", "b", "c"].map(str::to_owned));
        names.retain(|name| name != "f0500");
        test.source.set(r"C:\", answer(&names));
        test.watch.report(r"C:\", Change::Changed);
        let start = Instant::now();
        while test.names().len() != 1002 {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
            test.ready();
        }
        // The first row is gone, so the second keeps its place.
        assert!(
            (offset(&mut test) + 502.5).abs() < 0.01,
            "{}",
            offset(&mut test)
        );

        // A minimized window is not drawn between two refreshes.
        let moved = test.view.update(test.cx, |view, cx| {
            // As if three rows had come in above since the last frame.
            view.seen_from -= 3;
            view.keep_place(cx);
            view.keep_place(cx);
            view.scroll.0.borrow().base_handle.offset().y / px(ROW_HEIGHT)
        });
        assert!((moved + 505.5).abs() < 0.01, "{moved}");

        // At the top one stays at the top, to see what is new there.
        test.read(|view, _| {
            let handle = view.scroll.0.borrow().base_handle.clone();
            handle.set_offset(gpui::point(px(0.0), px(0.0)));
        });
        names.insert(0, "0".to_owned());
        test.source.set(r"C:\", answer(&names));
        test.keys("f5");
        assert!(offset(&mut test).abs() < 0.01);
    }

    #[gpui::test]
    fn rows_ask_for_the_icons_on_screen_once(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let names: Vec<_> = (0..1000)
            .map(|ix| format!("f{ix:04}.{}", if ix < 500 { "txt" } else { "jpg" }))
            .collect();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        test.source.set(r"C:\Ảnh", Answer::names(&names));
        let before = test.icons.asked().len();
        test.keys("home enter");
        let start = Instant::now();
        let kind = |name: &str| fm_engine::IconKey::Kind(name.encode_utf16().collect());
        while !test.read(|view, cx| view.icons.read(cx).find(&kind("txt")).is_some()) {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
            test.ready();
        }
        test.keys("down down");
        let asked = test.icons.asked();
        // The folder before this one showed a text file as well.
        assert!(!asked.contains(&kind("jpg")));
        assert!(asked.len() <= before + 1);
        test.keys("end");
        while !test.icons.asked().contains(&kind("jpg")) {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
            test.ready();
        }
    }
}
