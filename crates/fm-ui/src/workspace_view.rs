use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fm_core::Location;
use fm_engine::ops::{Answer, Reply, Request};
use fm_engine::{ArchiveKind, Clip, FileClipboard, Intent, Tool, UnpackTo};
use gpui::{
    AccessibleAction, AnyElement, AnyWindowHandle, App, Bounds, ClickEvent, Context, Entity,
    KeyBinding, MouseButton, MouseMoveEvent, Render, Role, ScrollHandle, Task, TitlebarOptions,
    WeakEntity, Window, WindowBounds, WindowControlArea, WindowHandle, WindowOptions, actions, div,
    prelude::*, px, rgb, size,
};

use crate::browser::{Browser, Notice, Services};
use crate::browser_view::{
    self, BrowserView, BrowserViewEvent, ClosePreview, CopyAcross, ICON_SIZE, ICONS, Layout,
    MoveAcross, PageDownInPreview, PageUpInPreview, picture,
};
use crate::command::Command;
use crate::icon_cache::IconCache;
use crate::jobs::{Ended, JobList, ShowErrors};
use crate::places::Places;
use crate::preview::{Over, PreviewView};
use crate::question_view::{self, Decided, QuestionView};
use crate::sidebar::{self, Sidebar, SidebarEvent};
use crate::text::{self, Prompt};
use crate::theme::Theme;
use crate::workspace::{Tabs, has_room_for_places, preview_width, split};

const TITLE_HEIGHT: f32 = 40.0;
const CONTROL_WIDTH: f32 = 46.0;
const CONTROLS_WIDTH: f32 = 3.0 * CONTROL_WIDTH;
/// There is always this much beside the tabs to move the window by.
const GRIP_WIDTH: f32 = 40.0;
const TAB_WIDTH: f32 = 200.0;
const NARROWEST_TAB: f32 = 90.0;
const DIVIDER_WIDTH: f32 = 6.0;
/// Of the preview beside the lists, with its divider. A new window still has room for the
/// words on the buttons.
const PREVIEW_WIDTH: f32 = 296.0;
const ICON_CLOSE: &str = "\u{E8BB}";
const ICON_ADD: &str = "\u{E710}";
const ICON_MINIMIZE: &str = "\u{E921}";
const ICON_MAXIMIZE: &str = "\u{E922}";
const ICON_RESTORE: &str = "\u{E923}";
const ICON_FOLDER: &str = "\u{E8B7}";

/// Entries that tabs out of sight may keep in memory together.
const HIDDEN_ENTRIES: usize = 100_000;

/// Closed tabs that can be opened again.
const REMEMBERED: usize = 20;

/// How long the window waits for stopped jobs to clean up before it closes all the same. A
/// server that is gone must not hold it.
const FAREWELL: Duration = Duration::from_secs(5);

actions!(
    workspace,
    [
        NewTab,
        CloseTab,
        ReopenTab,
        NextTab,
        PreviousTab,
        Tab1,
        Tab2,
        Tab3,
        Tab4,
        Tab5,
        Tab6,
        Tab7,
        Tab8,
        Tab9,
        ToggleSecondPane,
        OtherPane,
        ToggleSidebar,
        TogglePreviewPane,
        Recycle,
        Erase,
        CopyFiles,
        CutFiles,
        PasteFiles,
        OpenWith,
        CopyPath,
        UnpackHere,
        UnpackToFolder,
        PackRar,
        PackZip,
        OpenTerminal,
        ShowProperties,
        MoreOptions,
        NextButton,
        PreviousButton,
        LeaveJobs,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let window = Some("Workspace");
    let list = Some("List");
    cx.bind_keys([
        KeyBinding::new("ctrl-t", NewTab, window),
        KeyBinding::new("ctrl-w", CloseTab, window),
        KeyBinding::new("ctrl-shift-t", ReopenTab, window),
        KeyBinding::new("ctrl-tab", NextTab, window),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, window),
        KeyBinding::new("ctrl-1", Tab1, window),
        KeyBinding::new("ctrl-2", Tab2, window),
        KeyBinding::new("ctrl-3", Tab3, window),
        KeyBinding::new("ctrl-4", Tab4, window),
        KeyBinding::new("ctrl-5", Tab5, window),
        KeyBinding::new("ctrl-6", Tab6, window),
        KeyBinding::new("ctrl-7", Tab7, window),
        KeyBinding::new("ctrl-8", Tab8, window),
        KeyBinding::new("ctrl-9", Tab9, window),
        KeyBinding::new("ctrl-\\", ToggleSecondPane, window),
        KeyBinding::new("f6", OtherPane, window),
        KeyBinding::new("alt-p", TogglePreviewPane, window),
        // Only while the keyboard is in the list. In a text field these keys mean the text.
        KeyBinding::new("delete", Recycle, list),
        KeyBinding::new("shift-delete", Erase, list),
        KeyBinding::new("ctrl-c", CopyFiles, list),
        KeyBinding::new("ctrl-x", CutFiles, list),
        KeyBinding::new("ctrl-v", PasteFiles, list),
        KeyBinding::new("ctrl-shift-c", CopyAcross, list),
        KeyBinding::new("ctrl-shift-x", MoveAcross, list),
        KeyBinding::new("alt-enter", ShowProperties, list),
        KeyBinding::new("tab", NextButton, window),
        KeyBinding::new("shift-tab", PreviousButton, window),
        KeyBinding::new("escape", LeaveJobs, Some("Jobs")),
    ]);
    question_view::bind_keys(cx);
    browser_view::bind_keys(cx);
}

struct Tab {
    view: Entity<BrowserView>,
    /// Counts up, so the smallest is the one out of sight for longest.
    left_at: u64,
}

struct Pane {
    tabs: Tabs<Tab>,
    scroll: ScrollHandle,
}

impl Pane {
    fn new(first: Tab) -> Self {
        Self {
            tabs: Tabs::new(first),
            scroll: ScrollHandle::new(),
        }
    }

    fn view(&self) -> &Entity<BrowserView> {
        &self.tabs.active().view
    }
}

/// A line that the person moves with the mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Divider {
    Panes,
    Preview,
}

/// What a question on the screen is about.
enum About {
    /// The question of a job, by its number.
    Job(u64),
    Closing,
    Errors,
}

/// Where new files of a job will show up, as it was when the job began.
struct Target {
    view: WeakEntity<BrowserView>,
    folder: PathBuf,
    picks: u64,
}

impl Target {
    /// Gives the reason when nothing can be put there.
    fn new(view: &Entity<BrowserView>, cx: &App) -> Result<Self, Notice> {
        let browser = view.read(cx).browser.read(cx);
        Ok(Self {
            view: view.downgrade(),
            folder: browser.folder_for_new()?.to_owned(),
            picks: browser.picks(),
        })
    }
}

/// The whole window: one or two panes, each with its tabs.
///
/// The keyboard is always in the active pane, and what is typed goes nowhere else.
pub struct WorkspaceView {
    services: Services,
    icons: Entity<IconCache>,
    places: Entity<Places>,
    sidebar: Entity<Sidebar>,
    /// The person wants to see it. A narrow window has no room for it all the same.
    wants_sidebar: bool,
    /// One or two.
    panes: Vec<Pane>,
    active: usize,
    /// The part of the width for the first of two panes.
    split: f32,
    dragged: Option<Divider>,
    closed: Vec<Location>,
    /// How often a tab went out of sight.
    left: u64,
    jobs: Entity<JobList>,
    /// Where to choose the new files of a job.
    targets: HashMap<u64, Target>,
    /// Where names were typed that are not yet given.
    namings: HashMap<u64, (WeakEntity<BrowserView>, Request)>,
    asking: Option<(About, Entity<QuestionView>)>,
    /// What the keyboard is at in the active list, on top of the panes.
    preview: Option<Entity<PreviewView>>,
    /// The person wants to see a preview beside the lists. They may need the room.
    wants_preview: bool,
    preview_width: f32,
    /// What is chosen in the active list, beside the panes. Only there while it is on screen.
    beside: Option<Entity<PreviewView>>,
    /// WinRAR is installed.
    has_archiver: bool,
    /// Uses the clipboard, one thing after another in the order of the keys.
    clip_work: Task<()>,
    /// The cut that was pasted last. It must not be pasted again.
    used_cut: Option<u32>,
    /// Waits for stopped jobs, and closes the window after that.
    farewell: Option<Task<()>>,
}

impl WorkspaceView {
    pub fn new(
        services: Services,
        start: Location,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.set_global(Theme::matching(window.appearance()));
        window
            .observe_window_appearance(|window, cx| {
                cx.set_global(Theme::matching(window.appearance()));
                window.refresh();
            })
            .detach();
        let icons = cx.new(|cx| IconCache::new(Arc::clone(&services.icons), cx));
        let source = Arc::clone(&services.places);
        let places = cx.new(|cx| Places::new(source, &services.watcher, cx));
        cx.observe(&places, |_, _, cx| cx.notify()).detach();
        // What was pinned or connected meanwhile shows once the person is back.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.places.read(cx).refresh();
            }
        })
        .detach();
        let sidebar = cx.new(|cx| Sidebar::new(places.clone(), icons.clone(), cx));
        cx.subscribe_in(&sidebar, window, |this, _, event, window, cx| {
            this.go_from_sidebar(event, window, cx);
        })
        .detach();
        let first = Self::tab(&services, &icons, &places, start, window, cx);
        let jobs = cx.new(|_| JobList::new(services.jobs.clone()));
        cx.observe_in(&jobs, window, |this, _, window, cx| {
            this.jobs_changed(window, cx);
        })
        .detach();
        cx.subscribe_in(&jobs, window, |this, _, ended: &Ended, window, cx| {
            this.choose_new(ended, cx);
            if let Some((view, request)) = this.namings.remove(&ended.id) {
                // Fails when the tab was closed.
                let _ = view.update(cx, |view, cx| {
                    view.named(&request, &ended.summary, window, cx);
                });
            }
            this.search_again(cx);
        })
        .detach();
        cx.subscribe_in(&jobs, window, |this, jobs, &ShowErrors(id), window, cx| {
            let prompt = jobs.read(cx).get(id).and_then(|job| job.errors());
            if let Some(prompt) = prompt {
                this.ask(About::Errors, prompt, window, cx);
            }
        })
        .detach();
        // As when a button that had the keyboard is gone.
        cx.on_focus_lost(window, |this, window, cx| this.arrive(window, cx))
            .detach();
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        let tools = Arc::clone(&services.tools);
        let can_archive = cx.background_spawn(async move { tools.can_archive() });
        cx.spawn(async move |this, cx| {
            let can_archive = can_archive.await;
            // Fails only when the window is gone.
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.has_archiver = can_archive;
                cx.notify();
            });
        })
        .detach();
        let workspace = Self {
            has_archiver: false,
            services,
            icons,
            places,
            sidebar,
            wants_sidebar: true,
            panes: vec![Pane::new(first)],
            active: 0,
            split: 0.5,
            dragged: None,
            closed: Vec::new(),
            left: 0,
            jobs,
            targets: HashMap::new(),
            namings: HashMap::new(),
            asking: None,
            preview: None,
            wants_preview: true,
            preview_width: PREVIEW_WIDTH,
            beside: None,
            clip_work: Task::ready(()),
            used_cut: None,
            farewell: None,
        };
        workspace.arrive(window, cx);
        workspace
    }

    #[cfg(feature = "bench")]
    pub(crate) fn jobs(&self) -> &Entity<JobList> {
        &self.jobs
    }

    pub(crate) fn active_view(&self) -> &Entity<BrowserView> {
        self.panes[self.active].view()
    }

    fn tab(
        services: &Services,
        icons: &Entity<IconCache>,
        places: &Entity<Places>,
        at: Location,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let view =
            cx.new(|cx| BrowserView::new(services.clone(), icons.clone(), places.clone(), at, cx));
        cx.subscribe_in(&view, window, |this, view, event, window, cx| match event {
            BrowserViewEvent::Moved => {
                if view == this.active_view() {
                    this.show_title(window, cx);
                }
                cx.notify();
            }
            BrowserViewEvent::OpenInTab(folder) => this.open(folder.clone(), window, cx),
            BrowserViewEvent::Preview => this.toggle_preview(window, cx),
            BrowserViewEvent::Act(command) => this.act(view, *command, window, cx),
            BrowserViewEvent::Name(request) => {
                let jobs = &this.jobs;
                let id = jobs.update(cx, |jobs, cx| jobs.start(request.clone(), cx));
                let named = (view.downgrade(), request.clone());
                this.namings.insert(id, named);
            }
        })
        .detach();
        let browser = view.read(cx).browser.clone();
        // A tab may finish reading only after it was left.
        cx.observe(&browser, |this, _, cx| this.save_memory(cx))
            .detach();
        Tab { view, left_at: 0 }
    }

    /// After a job, what was found before may be elsewhere or gone.
    fn search_again(&self, cx: &mut Context<Self>) {
        for tab in self.panes.iter().flat_map(|pane| pane.tabs.iter()) {
            let browser = tab.view.read(cx).browser.clone();
            browser.update(cx, Browser::search_again);
        }
    }

    fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.is_some() {
            self.close_preview(cx);
            return;
        }
        let list = self.active_view().clone();
        let services = &self.services;
        let Some(preview) = PreviewView::open(&list, services, window, cx) else {
            return;
        };
        cx.subscribe(&preview, |this, preview, _: &Over, cx| {
            if this.preview.as_ref() == Some(&preview) {
                this.close_preview(cx);
            }
        })
        .detach();
        if let Some(beside) = &self.beside {
            beside.update(cx, PreviewView::pause);
        }
        list.update(cx, |list, cx| list.set_previewing(true, cx));
        self.preview = Some(preview);
        cx.notify();
    }

    fn close_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(preview) = self.preview.take() {
            preview.update(cx, PreviewView::close);
            self.active_view()
                .update(cx, |list, cx| list.set_previewing(false, cx));
            cx.notify();
        }
    }

    /// Brings the preview beside the lists in line with what is on screen.
    fn update_beside(&mut self, width: f32, window: &Window, cx: &mut Context<Self>) {
        if width == 0.0 {
            if let Some(beside) = self.beside.take() {
                beside.update(cx, PreviewView::close);
            }
            return;
        }
        let list = self.active_view().clone();
        let scale = window.scale_factor();
        let pixels = |length: f32| (length * scale).round() as u32;
        let height = window.viewport_size().height.as_f32();
        let within = (pixels(width - DIVIDER_WIDTH), pixels(height));
        if let Some(beside) = &self.beside {
            beside.update(cx, |beside, cx| {
                beside.set_within(within, cx);
                beside.set_list(&list, cx);
            });
            return;
        }
        let beside = PreviewView::beside(&list, &self.services, within, window, cx);
        cx.subscribe(&beside, |this, _, _: &Over, cx| {
            this.wants_preview = false;
            cx.notify();
        })
        .detach();
        self.beside = Some(beside);
    }

    fn page_in_preview(&self, is_down: bool, cx: &mut Context<Self>) {
        if let Some(preview) = &self.preview {
            preview.update(cx, |preview, cx| preview.page(is_down, cx));
        }
    }

    /// The icons on the tabs, beside those of the lists.
    fn show_icons_of_tabs(&self, window: &Window, cx: &mut Context<Self>) {
        let places = self.places.read(cx);
        let tabs = self.panes.iter().flat_map(|pane| pane.tabs.iter());
        let keys: Vec<_> = tabs
            .map(|tab| places.icon(tab.view.read(cx).location(cx)))
            .collect();
        let size = (ICON_SIZE * window.scale_factor()).round() as u32;
        let who = cx.entity_id();
        self.icons
            .update(cx, |icons, cx| icons.show(who, &keys, size, cx));
    }

    fn show_title(&self, window: &mut Window, cx: &App) {
        let at = self.active_view().read(cx).location(cx);
        window.set_window_title(&self.places.read(cx).name(at));
    }

    /// Before another tab or pane becomes the active one.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_preview(cx);
        self.active_view()
            .update(cx, |view, cx| view.leave(window, cx));
    }

    /// After another tab or pane became the active one.
    fn arrive(&self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = &self.panes[self.active];
        pane.scroll.scroll_to_item(pane.tabs.active_ix());
        match &self.asking {
            Some((_, question)) => question.update(cx, |question, cx| question.focus(window, cx)),
            None => pane.view().update(cx, |view, cx| view.focus(window, cx)),
        }
        self.show_title(window, cx);
        cx.notify();
    }

    /// Changes the tabs of the active pane and shows the one that is active afterwards.
    fn change_tabs<R>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Tabs<Tab>) -> R,
    ) -> R {
        self.leave(window, cx);
        let before = self.active_view().clone();
        let result = change(&mut self.panes[self.active].tabs);
        let now = self.active_view().clone();
        if now != before {
            self.hide(&before, cx);
            now.update(cx, |view, cx| view.set_visible(true, cx));
            self.save_memory(cx);
        }
        self.arrive(window, cx);
        result
    }

    /// Notes that a tab is out of sight from now on.
    fn hide(&mut self, view: &Entity<BrowserView>, cx: &mut Context<Self>) {
        view.update(cx, |view, cx| view.set_visible(false, cx));
        self.left += 1;
        for pane in &mut self.panes {
            for tab in pane.tabs.iter_mut() {
                if tab.view == *view {
                    tab.left_at = self.left;
                }
            }
        }
    }

    /// Lets the tabs that were left first forget their rows until the rest is small enough.
    fn save_memory(&mut self, cx: &mut Context<Self>) {
        let mut hidden: Vec<_> =
            self.panes
                .iter()
                .flat_map(|pane| {
                    let active = pane.tabs.active_ix();
                    pane.tabs.iter().enumerate().filter_map(move |(ix, tab)| {
                        (ix != active).then_some((tab.left_at, &tab.view))
                    })
                })
                .map(|(left_at, view)| (left_at, view.read(cx).browser.read(cx).total(), view))
                .collect();
        hidden.sort_by_key(|&(left_at, ..)| left_at);
        let mut entries: usize = hidden.iter().map(|&(_, total, _)| total).sum();
        for (_, total, view) in hidden {
            if entries <= HIDDEN_ENTRIES {
                return;
            }
            view.update(cx, |view, cx| view.forget_rows(cx));
            entries -= total;
        }
    }

    fn open(&mut self, at: Location, window: &mut Window, cx: &mut Context<Self>) {
        let tab = Self::tab(&self.services, &self.icons, &self.places, at, window, cx);
        self.change_tabs(window, cx, |tabs| tabs.open(tab));
    }

    pub(crate) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.active_view().read(cx).location(cx).clone();
        self.open(here, window, cx);
    }

    fn reopen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(at) = self.closed.pop() {
            self.open(at, window, cx);
        }
    }

    /// Ends the work for a closed tab and notes where it was.
    fn bury(&mut self, closed: &Tab, cx: &mut Context<Self>) {
        closed.view.update(cx, BrowserView::close);
        self.closed.push(closed.view.read(cx).location(cx).clone());
        if self.closed.len() > REMEMBERED {
            self.closed.remove(0);
        }
    }

    /// Closes a tab of the active pane; with its last tab the pane, and with that the window.
    fn close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(closed) = self.change_tabs(window, cx, |tabs| tabs.close(ix)) {
            self.bury(&closed, cx);
        } else if self.panes.len() == 2 {
            self.close_pane(self.active, window, cx);
        } else if self.may_close(window, cx) {
            window.remove_window();
        }
    }

    fn close_pane(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.leave(window, cx);
        let closed = self.panes.remove(ix);
        for tab in closed.tabs.iter() {
            self.bury(tab, cx);
        }
        self.active = 0;
        self.dragged = None;
        self.arrive(window, cx);
    }

    pub(crate) fn select(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.change_tabs(window, cx, |tabs| tabs.select(ix));
    }

    /// Opens a second pane at the same place, or closes the one not in use.
    fn toggle_second_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.len() == 2 {
            self.close_pane(1 - self.active, window, cx);
            return;
        }
        self.leave(window, cx);
        let here = self.active_view().read(cx).location(cx).clone();
        let tab = Self::tab(&self.services, &self.icons, &self.places, here, window, cx);
        self.panes.push(Pane::new(tab));
        self.active = 1;
        self.arrive(window, cx);
    }

    fn notice(&self, notice: Notice, cx: &mut Context<Self>) {
        let browser = self.active_view().read(cx).browser.clone();
        browser.update(cx, |browser, cx| browser.show_notice(notice, cx));
    }

    /// Starts a job with what is chosen, if anything is.
    fn delete_chosen(&self, request: fn(Vec<PathBuf>) -> Request, cx: &mut Context<Self>) {
        let items = self.active_view().read(cx).browser.read(cx).chosen();
        self.jobs
            .update(cx, |jobs, cx| jobs.delete(items, request, cx));
    }

    fn start(&mut self, intent: Intent, items: Vec<PathBuf>, at: Target, cx: &mut Context<Self>) {
        let to = at.folder.clone();
        let request = match intent {
            Intent::Copy => Request::Copy { items, to },
            Intent::Move => Request::Move { items, to },
        };
        let id = self.jobs.update(cx, |jobs, cx| jobs.start(request, cx));
        self.targets.insert(id, at);
    }

    /// Copies or moves what is chosen to where the other pane is.
    fn across(&mut self, intent: Intent, cx: &mut Context<Self>) {
        let Some(other) = self.panes.get(1 - self.active) else {
            self.notice(Notice::NoOtherPane, cx);
            return;
        };
        let items = self.active_view().read(cx).browser.read(cx).chosen();
        if items.is_empty() {
            return;
        }
        match Target::new(other.view(), cx) {
            Ok(at) => self.start(intent, items, at, cx),
            Err(notice) => self.notice(notice, cx),
        }
    }

    /// Uses the clipboard, which may have to wait for other programs, once it was used for
    /// what came before.
    fn use_clipboard<R: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(&dyn FileClipboard) -> R + Send + 'static,
        then: impl FnOnce(&mut Self, R, &mut Context<Self>) + 'static,
    ) {
        let before = std::mem::replace(&mut self.clip_work, Task::ready(()));
        let clipboard = Arc::clone(&self.services.clipboard);
        self.clip_work = cx.spawn(async move |this, cx| {
            before.await;
            let result = cx.background_spawn(async move { work(&*clipboard) }).await;
            // Fails only when the window is gone.
            let _ = this.update(cx, |this, cx| then(this, result, cx));
        });
    }

    fn put(&mut self, intent: Intent, cx: &mut Context<Self>) {
        let items = self.active_view().read(cx).browser.read(cx).chosen();
        if items.is_empty() {
            return;
        }
        self.use_clipboard(
            cx,
            move |clipboard| clipboard.put(&items, intent),
            |this, result, cx| {
                if let Err(error) = result {
                    this.notice(Notice::Clipboard(error), cx);
                }
            },
        );
    }

    /// Hands what is chosen, or the folder itself, to another program.
    fn use_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        let browser = self.active_view().read(cx).browser.clone();
        let items = browser.read(cx).items_for(tool);
        if items.is_empty() {
            return;
        }
        let tools = Arc::clone(&self.services.tools);
        let started = cx.background_spawn(async move { tools.run(tool, &items) });
        cx.spawn(async move |_, cx| {
            if let Err(error) = started.await {
                // The person sees it where they asked for it.
                browser.update(cx, |browser, cx| {
                    browser.show_notice(Notice::CannotUse { tool, error }, cx);
                });
            }
        })
        .detach();
    }

    /// Puts the paths on the clipboard as text, each in quotes like Explorer does.
    fn copy_path(&mut self, cx: &mut Context<Self>) {
        let browser = self.active_view().read(cx).browser.read(cx);
        let items = browser.paths_to_copy();
        if items.is_empty() {
            return;
        }
        self.use_clipboard(
            cx,
            move |clipboard| clipboard.put_text(&text::quoted(&items)),
            |this, result, cx| {
                if let Err(error) = result {
                    this.notice(Notice::Clipboard(error), cx);
                }
            },
        );
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let at = match Target::new(self.active_view(), cx) {
            Ok(at) => at,
            Err(notice) => return self.notice(notice, cx),
        };
        let get = |clipboard: &dyn FileClipboard| clipboard.get();
        self.use_clipboard(cx, get, |this, clip, cx| {
            let Clip {
                items,
                intent,
                ticket,
            } = match clip {
                Ok(Some(clip)) if this.used_cut != Some(clip.ticket) => clip,
                Ok(_) => return this.notice(Notice::NothingToPaste, cx),
                Err(error) => return this.notice(Notice::Clipboard(error), cx),
            };
            this.start(intent, items, at, cx);
            if intent == Intent::Move {
                // What has these names later may be something else.
                this.used_cut = Some(ticket);
                // If that fails, it is still not pasted twice here.
                this.use_clipboard(
                    cx,
                    move |clipboard| clipboard.clear_if(ticket),
                    |_, _, _| {},
                );
            }
        });
    }

    /// Chooses the files that a job made, if the person still is where they wanted them and
    /// did not choose anything else.
    fn choose_new(&mut self, ended: &Ended, cx: &mut Context<Self>) {
        let Some(at) = self.targets.remove(&ended.id) else {
            return;
        };
        let Some(view) = at.view.upgrade() else {
            return;
        };
        let added = ended.summary.added.iter();
        let names = added
            .filter(|path| path.parent() == Some(at.folder.as_path()))
            .map(|path| Location::Folder(path.clone()).name())
            .collect();
        let browser = view.read(cx).browser.clone();
        browser.update(cx, |browser, cx| {
            if browser.picks() == at.picks {
                browser.choose_names(at.folder, names, cx);
            }
        });
    }

    /// Puts a question on top of everything, in place of the one before.
    fn ask(&mut self, about: About, prompt: Prompt, window: &mut Window, cx: &mut Context<Self>) {
        if self.asking.is_none() {
            self.leave(window, cx);
        }
        let question = cx.new(|cx| QuestionView::new(prompt, cx));
        cx.subscribe_in(&question, window, |this, question, decided, window, cx| {
            // A second press may come before the window is drawn again.
            if this.asking.as_ref().is_some_and(|(_, now)| now == question) {
                this.decide(*decided, window, cx);
            }
        })
        .detach();
        self.asking = Some((about, question));
        self.arrive(window, cx);
    }

    /// Takes the question off the screen and shows the next one, if there is one.
    fn stop_asking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.asking = None;
        self.arrive(window, cx);
        self.jobs_changed(window, cx);
    }

    fn decide(&mut self, decided: Decided, window: &mut Window, cx: &mut Context<Self>) {
        let Some((about, _)) = self.asking.take() else {
            return;
        };
        match about {
            About::Job(number) => {
                let answer = match (self.jobs.read(cx).question(), decided) {
                    (Some((now, question)), Decided::Button { ix, for_all }) if now == number => {
                        let reply = question.replies().get(ix).copied();
                        reply.map(|reply| Answer { reply, for_all })
                    }
                    _ => None,
                };
                let answer = answer.unwrap_or(Answer {
                    reply: Reply::Cancel,
                    for_all: false,
                });
                self.jobs
                    .update(cx, |jobs, cx| jobs.answer(number, answer, cx));
            }
            About::Closing if matches!(decided, Decided::Button { ix: 1, .. }) => {
                self.jobs.update(cx, JobList::stop_all);
                let patience = cx.background_executor().timer(FAREWELL);
                self.farewell = Some(cx.spawn_in(window, async move |_, cx| {
                    patience.await;
                    // Fails when the window is gone already.
                    let _ = cx.update(|window, _| window.remove_window());
                }));
            }
            About::Closing | About::Errors => {}
        }
        self.stop_asking(window, cx);
    }

    /// Whether the window can close now. If not, asks.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let running = self.jobs.read(cx).running();
        if running == 0 {
            return true;
        }
        if self.farewell.is_none() && !matches!(self.asking, Some((About::Closing, _))) {
            self.ask(About::Closing, text::closing(running), window, cx);
        }
        false
    }

    /// Brings the question on the screen in line with what the jobs ask.
    fn jobs_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let jobs = self.jobs.read(cx);
        let is_idle = jobs.running() == 0;
        let is_answered = match &self.asking {
            Some((About::Job(number), _)) => jobs.question().is_none_or(|(now, _)| now != *number),
            Some((About::Closing, _)) => is_idle,
            Some((About::Errors, _)) | None => false,
        };
        // The person wanted it closed, unless there is something to read first.
        let wants_to_close =
            self.farewell.is_some() || matches!(self.asking, Some((About::Closing, _)));
        if is_idle && wants_to_close && (self.farewell.is_some() || !jobs.went_wrong()) {
            window.remove_window();
            return;
        }
        if is_answered {
            self.stop_asking(window, cx);
            return;
        }
        if self.asking.is_none()
            && self.farewell.is_none()
            && let Some((number, question)) = jobs.question()
        {
            let dates = &self.services.dates;
            let prompt = text::question(question, |modified| dates.date(modified));
            self.ask(About::Job(number), prompt, window, cx);
        }
    }

    fn activate(&mut self, pane: usize, window: &mut Window, cx: &mut Context<Self>) {
        if pane != self.active && pane < self.panes.len() {
            self.leave(window, cx);
            self.active = pane;
            self.arrive(window, cx);
        }
    }

    fn drag(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(divider) = self.dragged else {
            return;
        };
        if event.pressed_button == Some(MouseButton::Left) {
            let x = event.position.x.as_f32();
            let width = window.viewport_size().width.as_f32();
            let places = self.places_width(window);
            match divider {
                Divider::Panes => {
                    let lists = width - places - self.preview_width(window);
                    self.split = (x - places) / lists;
                }
                Divider::Preview => {
                    let wanted = width - x + DIVIDER_WIDTH / 2.0;
                    self.preview_width = preview_width(wanted, width - places, self.panes.len());
                }
            }
        } else {
            // The button came up outside of the window.
            self.dragged = None;
        }
        cx.notify();
    }

    fn tab_strip(&self, pane_ix: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx);
        let pane = &self.panes[pane_ix];
        let count = pane.tabs.len();
        let places = self.places.read(cx);
        let icons = self.icons.read(cx);
        let tabs: Vec<_> = pane
            .tabs
            .iter()
            .enumerate()
            .map(|(ix, tab)| {
                let at = tab.view.read(cx).location(cx);
                let name = places.name(at);
                let image = icons.find(&places.icon(at));
                let is_active = ix == pane.tabs.active_ix();
                let close = div()
                    .id(("close", ix))
                    .role(Role::Button)
                    .aria_label(text::close_tab(&name))
                    .flex_none()
                    .size(px(20.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .font_family(ICONS)
                    .text_size(px(10.0))
                    .hover(|button| button.bg(theme.border))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.activate(pane_ix, window, cx);
                        this.close(ix, window, cx);
                    }))
                    .child(ICON_CLOSE);
                div()
                    .id(("tab", ix))
                    .debug_selector(|| format!("tab {pane_ix} {ix}"))
                    .role(Role::Tab)
                    .aria_label(name.clone())
                    .aria_selected(is_active)
                    .aria_position_in_set(ix + 1)
                    .aria_size_of_set(count)
                    .w(px(TAB_WIDTH))
                    .min_w(px(NARROWEST_TAB))
                    .flex_shrink(1.0)
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl_3()
                    .pr_1()
                    .rounded_t(px(6.0))
                    .map(|tab| {
                        if is_active {
                            tab.bg(theme.bar)
                        } else {
                            tab.text_color(theme.muted)
                                .hover(|tab| tab.bg(theme.hovered))
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate(pane_ix, window, cx);
                        this.select(ix, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            this.activate(pane_ix, window, cx);
                            this.close(ix, window, cx);
                        }),
                    )
                    .child(picture(image, ICON_FOLDER, theme.folder, ICON_SIZE))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(close)
            })
            .collect();
        div()
            // What is inside has the same names in both panes, and screen readers would miss one.
            .id(("tabs of pane", pane_ix))
            .flex()
            .min_w_0()
            .h_full()
            .items_center()
            .pt_2()
            .pl_2()
            .child(
                div()
                    .id("tabs")
                    .role(Role::TabList)
                    .aria_label(text::TABS)
                    .track_scroll(&pane.scroll)
                    .overflow_x_scroll()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .children(tabs),
            )
            .child(
                div()
                    .id("new tab")
                    .debug_selector(|| format!("new tab {pane_ix}"))
                    .role(Role::Button)
                    .aria_label(text::NEW_TAB)
                    .flex_none()
                    .size(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .font_family(ICONS)
                    .text_size(px(12.0))
                    .hover(|button| button.bg(theme.hovered))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate(pane_ix, window, cx);
                        this.new_tab(window, cx);
                    }))
                    .child(ICON_ADD),
            )
            // Beside the tabs and not behind them, or Windows would move the window instead of
            // giving them the click.
            .child(
                div()
                    .debug_selector(|| format!("grip {pane_ix}"))
                    .window_control_area(WindowControlArea::Drag)
                    .flex_1()
                    .min_w(px(GRIP_WIDTH))
                    .h_full(),
            )
    }

    /// The places need this much of the window.
    fn places_width(&self, window: &Window) -> f32 {
        let width = window.viewport_size().width.as_f32();
        if self.wants_sidebar && has_room_for_places(width, sidebar::WIDTH) {
            sidebar::WIDTH
        } else {
            0.0
        }
    }

    /// The preview beside the lists needs this much of the window, with its divider.
    fn preview_width(&self, window: &Window) -> f32 {
        if !self.wants_preview {
            return 0.0;
        }
        let width = window.viewport_size().width.as_f32() - self.places_width(window);
        preview_width(self.preview_width, width, self.panes.len())
    }

    /// The row with all tabs. `first` is how wide the part of the first pane is.
    fn title_bar(&self, first: Option<f32>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut strips = vec![
            div()
                .h_full()
                .min_w_0()
                .map(|strip| match first {
                    Some(width) => strip.flex_none().w(px(width)),
                    None => strip.flex_1(),
                })
                .child(self.tab_strip(0, cx)),
        ];
        if first.is_some() {
            strips.push(
                div()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .child(self.tab_strip(1, cx)),
            );
        }
        div()
            .flex_none()
            .h(px(TITLE_HEIGHT))
            .pr(px(CONTROLS_WIDTH))
            .flex()
            .bg(Theme::of(cx).title)
            .children(strips)
    }

    /// The buttons for the window itself. Windows does what they are for.
    fn window_buttons(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx);
        let is_maximized = window.is_maximized();
        let button = |id: &'static str, icon, area| {
            div()
                .id(id)
                .debug_selector(|| id.to_owned())
                .role(Role::Button)
                .aria_label(id)
                .window_control_area(area)
                .w(px(CONTROL_WIDTH))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .font_family(ICONS)
                .text_size(px(10.0))
                .child(icon)
        };
        let plain = |button: gpui::Stateful<gpui::Div>| button.hover(|this| this.bg(theme.border));
        // A click with the mouse never gets here, so a screen reader needs a way of its own.
        let click = AccessibleAction::Click;
        let this = cx.weak_entity();
        let (size, size_icon) = if is_maximized {
            (text::RESTORE, ICON_RESTORE)
        } else {
            (text::MAXIMIZE, ICON_MAXIMIZE)
        };
        div()
            .absolute()
            .top_0()
            .right_0()
            .h(px(TITLE_HEIGHT))
            .flex()
            .child(
                plain(button(
                    text::MINIMIZE,
                    ICON_MINIMIZE,
                    WindowControlArea::Min,
                ))
                .on_a11y_action(click, |_, window, _| window.minimize_window()),
            )
            .child(
                plain(button(size, size_icon, WindowControlArea::Max))
                    // GPUI has no way back from there except the click.
                    .when(!is_maximized, |button| {
                        button.on_a11y_action(click, |_, window, _| window.zoom_window())
                    }),
            )
            .child(
                button(text::CLOSE_WINDOW, ICON_CLOSE, WindowControlArea::Close)
                    .hover(|this| this.bg(rgb(0xc42b1c)).text_color(gpui::white()))
                    .on_a11y_action(click, move |_, window, cx| {
                        let may_close = this.update(cx, |this, cx| this.may_close(window, cx));
                        // Without the content of the window nothing speaks against it.
                        if may_close.unwrap_or(true) {
                            window.remove_window();
                        }
                    }),
            )
    }

    /// Does what a button or a menu of `view` says, exactly as if its key were pressed there.
    fn act(
        &mut self,
        view: &Entity<BrowserView>,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.panes.iter().position(|pane| pane.view() == view);
        // A question comes first, and a tab out of sight has no buttons.
        let (Some(pane), None) = (pane, &self.asking) else {
            return;
        };
        self.activate(pane, window, cx);
        view.update(cx, |view, cx| view.focus_list(window, cx));
        if let Some(action) = command.action() {
            window.dispatch_action(action, cx);
        }
    }

    fn go_from_sidebar(
        &mut self,
        event: &SidebarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.asking.is_some() {
            return;
        }
        self.close_preview(cx);
        let view = self.active_view().clone();
        match event {
            SidebarEvent::Go(at) => view.update(cx, |view, cx| view.go_to(at.clone(), window, cx)),
            SidebarEvent::OpenInTab(at) => self.open(at.clone(), window, cx),
            SidebarEvent::TypeNetwork => view.update(cx, |view, cx| view.type_network(window, cx)),
        }
    }

    fn pane(
        &self,
        ix: usize,
        width: f32,
        sidebar: Option<Entity<Sidebar>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::of(cx);
        let is_split = self.panes.len() == 2;
        let is_active = ix == self.active;
        let layout = Layout {
            width,
            is_split,
            wants_sidebar: self.wants_sidebar,
            wants_preview: self.wants_preview,
            has_archiver: self.has_archiver,
            sidebar,
        };
        let view = self.panes[ix].view().clone();
        view.update(cx, |view, _| view.set_layout(layout));
        div()
            .id(("pane", ix))
            .h_full()
            .min_w_0()
            .map(|pane| {
                if is_split && ix == 0 {
                    pane.flex_none().w(px(width))
                } else {
                    pane.flex_1()
                }
            })
            .flex()
            .flex_col()
            .when(is_split, |pane| {
                pane.border_1().border_color(if is_active {
                    theme.accent
                } else {
                    theme.border
                })
            })
            // Before what was clicked sees it: that may move the keyboard further.
            .capture_any_mouse_down(cx.listener(move |this, _, window, cx| {
                this.activate(ix, window, cx);
            }))
            .child(div().flex_1().min_h_0().child(view))
            .into_any_element()
    }

    fn divider(&self, at: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("divider")
            .role(Role::Splitter)
            .aria_label(text::DIVIDER)
            .aria_numeric_value(f64::from((at * 100.0).round()))
            .flex_none()
            .w(px(DIVIDER_WIDTH))
            .h_full()
            .cursor_col_resize()
            .bg(Theme::of(cx).bar)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragged = Some(Divider::Panes)),
            )
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.split = 0.5;
                    cx.notify();
                }
            }))
    }

    fn preview_divider(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("preview divider")
            .debug_selector(|| "preview divider".to_owned())
            .role(Role::Splitter)
            .aria_label(text::PREVIEW_DIVIDER)
            .flex_none()
            .w(px(DIVIDER_WIDTH))
            .h_full()
            .cursor_col_resize()
            .bg(Theme::of(cx).bar)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragged = Some(Divider::Preview)),
            )
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.preview_width = PREVIEW_WIDTH;
                    cx.notify();
                }
            }))
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let is_split = self.panes.len() == 2;
        let places = self.places_width(window);
        let preview = self.preview_width(window);
        self.update_beside(preview, window, cx);
        // For the places and the lists.
        let width = window.viewport_size().width.as_f32() - preview;
        let sidebar = (places > 0.0).then(|| self.sidebar.clone());
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_here(self.panes[self.active].view().read(cx).location(cx));
            if places == 0.0 {
                sidebar.leave(cx);
            }
        });
        self.show_icons_of_tabs(window, cx);
        let mut content = Vec::new();
        let mut title_of_first = None;
        if is_split {
            // Both panes share the places, so those are beside them.
            let rest = width - places;
            let at = split(self.split, rest);
            let first = rest * at - DIVIDER_WIDTH / 2.0;
            title_of_first = Some(places + first + DIVIDER_WIDTH);
            content.extend(sidebar.map(IntoElement::into_any_element));
            content.push(self.pane(0, first, None, cx));
            content.push(self.divider(at, cx).into_any_element());
            content.push(self.pane(1, rest - first - DIVIDER_WIDTH, None, cx));
        } else {
            content.push(self.pane(0, width, sidebar, cx));
        }
        if let Some(beside) = self.beside.clone() {
            content.push(self.preview_divider(cx).into_any_element());
            let beside = div()
                .flex_none()
                .w(px(preview - DIVIDER_WIDTH))
                .h_full()
                .child(beside);
            content.push(beside.into_any_element());
        }
        let question = self.asking.as_ref().map(|(_, question)| question.clone());
        let panes = div()
            .key_context("Workspace")
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &NewTab, window, cx| this.new_tab(window, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                let active = this.panes[this.active].tabs.active_ix();
                this.close(active, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ReopenTab, window, cx| this.reopen(window, cx)))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                this.change_tabs(window, cx, |tabs| tabs.cycle(true));
            }))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                this.change_tabs(window, cx, |tabs| tabs.cycle(false));
            }))
            .on_action(cx.listener(|this, _: &Tab1, window, cx| this.select(0, window, cx)))
            .on_action(cx.listener(|this, _: &Tab2, window, cx| this.select(1, window, cx)))
            .on_action(cx.listener(|this, _: &Tab3, window, cx| this.select(2, window, cx)))
            .on_action(cx.listener(|this, _: &Tab4, window, cx| this.select(3, window, cx)))
            .on_action(cx.listener(|this, _: &Tab5, window, cx| this.select(4, window, cx)))
            .on_action(cx.listener(|this, _: &Tab6, window, cx| this.select(5, window, cx)))
            .on_action(cx.listener(|this, _: &Tab7, window, cx| this.select(6, window, cx)))
            .on_action(cx.listener(|this, _: &Tab8, window, cx| this.select(7, window, cx)))
            .on_action(cx.listener(|this, _: &Tab9, window, cx| this.select(8, window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSecondPane, window, cx| {
                this.toggle_second_pane(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OtherPane, window, cx| {
                this.activate(1 - this.active, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.wants_sidebar = !this.wants_sidebar;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TogglePreviewPane, _, cx| {
                this.wants_preview = !this.wants_preview;
                cx.notify();
            }))
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragged = None),
            )
            .on_action(cx.listener(|this, _: &Recycle, _, cx| {
                this.delete_chosen(|items| Request::Recycle { items }, cx);
            }))
            .on_action(cx.listener(|this, _: &Erase, _, cx| {
                this.delete_chosen(|items| Request::Erase { items }, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyFiles, _, cx| this.put(Intent::Copy, cx)))
            .on_action(cx.listener(|this, _: &CutFiles, _, cx| this.put(Intent::Move, cx)))
            .on_action(cx.listener(|this, _: &PasteFiles, _, cx| this.paste(cx)))
            .on_action(cx.listener(|this, _: &CopyAcross, _, cx| this.across(Intent::Copy, cx)))
            .on_action(cx.listener(|this, _: &MoveAcross, _, cx| this.across(Intent::Move, cx)))
            .on_action(cx.listener(|this, _: &OpenWith, _, cx| this.use_tool(Tool::OpenWith, cx)))
            .on_action(cx.listener(|this, _: &ShowProperties, _, cx| {
                this.use_tool(Tool::Properties, cx);
            }))
            .on_action(cx.listener(|this, _: &MoreOptions, _, cx| {
                this.use_tool(Tool::MoreOptions, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenTerminal, _, cx| {
                this.use_tool(Tool::Terminal, cx);
            }))
            .on_action(cx.listener(|this, _: &UnpackHere, _, cx| {
                this.use_tool(Tool::Unpack(UnpackTo::Here), cx);
            }))
            .on_action(cx.listener(|this, _: &UnpackToFolder, _, cx| {
                this.use_tool(Tool::Unpack(UnpackTo::OwnFolder), cx);
            }))
            .on_action(cx.listener(|this, _: &PackRar, _, cx| {
                this.use_tool(Tool::Pack(ArchiveKind::Rar), cx);
            }))
            .on_action(cx.listener(|this, _: &PackZip, _, cx| {
                this.use_tool(Tool::Pack(ArchiveKind::Zip), cx);
            }))
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| this.copy_path(cx)))
            .on_action(cx.listener(|_, _: &NextButton, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &PreviousButton, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &ClosePreview, _, cx| this.close_preview(cx)))
            .on_action(cx.listener(|this, _: &PageUpInPreview, _, cx| {
                this.page_in_preview(false, cx);
            }))
            .on_action(cx.listener(|this, _: &PageDownInPreview, _, cx| {
                this.page_in_preview(true, cx);
            }))
            .on_action(cx.listener(|this, _: &LeaveJobs, window, cx| this.arrive(window, cx)))
            .child(self.title_bar(title_of_first, cx))
            .child(div().flex_1().min_h_0().w_full().flex().children(content))
            .child(self.jobs.clone());
        // Beside the panes and not inside, so that no key gets from a question to them.
        div()
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.text)
            .font_family("Segoe UI")
            .text_size(px(14.0))
            .child(panes)
            .children(self.preview.clone())
            .when_some(question, |window, question| {
                // The tabs are out of reach, but the window can still be moved.
                window.child(question).child(
                    div()
                        .debug_selector(|| "grip of question".to_owned())
                        .window_control_area(WindowControlArea::Drag)
                        .absolute()
                        .top_0()
                        .left_0()
                        .right(px(CONTROLS_WIDTH))
                        .h(px(TITLE_HEIGHT)),
                )
            })
            .child(self.window_buttons(window, cx))
    }
}

/// Opens the window that browses from `start`.
pub fn open_window(
    services: Services,
    start: Location,
    cx: &mut App,
) -> Task<anyhow::Result<AnyWindowHandle>> {
    let window = open_view(services, start, cx);
    cx.spawn(async move |_| Ok(window.await?.into()))
}

pub(crate) fn open_view(
    services: Services,
    start: Location,
    cx: &mut App,
) -> Task<anyhow::Result<WindowHandle<WorkspaceView>>> {
    bind_keys(cx);
    let bounds = Bounds::centered(None, size(px(1000.0), px(680.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        // The tabs are where Windows would write the title.
        titlebar: Some(TitlebarOptions {
            appears_transparent: true,
            ..Default::default()
        }),
        window_min_size: Some(size(px(640.0), px(320.0))),
        // GPUI answers screen readers only once the window is complete. One that finds the
        // window earlier takes it for empty, and may never ask again.
        show: false,
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        window.activate_window();
        cx.new(|cx| WorkspaceView::new(services, start, window, cx))
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use fm_core::{Collation, EntryTable, RawEntry};
    use fm_engine::ops::{Jobs, OpError};
    use fm_engine::{
        Behind, Change, ClipError, DateText, Finder, Lister, OpenError, Opener, PlaceGroup,
        ToolError, Watcher,
    };
    use fm_testkit::{
        Answer, FakeClipboard, FakeDisk, FakeIcons, FakePlaces, FakePreview, FakeSound, FakeSource,
        FakeTools, FakeWatch, Fault, Gate, folder,
    };
    use gpui::{
        EntityInputHandler, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, TestAppContext,
        VisualTestContext, point,
    };

    use super::*;
    use crate::browser::{Browser, Status};
    use crate::jobs::State;
    use crate::menu::Entry;
    use crate::preview::Content;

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
            String::new()
        }
    }

    struct Test<'a> {
        source: Arc<FakeSource>,
        watch: Arc<FakeWatch>,
        disk: Arc<FakeDisk>,
        clipboard: Arc<FakeClipboard>,
        previews: Arc<FakePreview>,
        sounds: Arc<FakeSound>,
        tools: Arc<FakeTools>,
        places: Arc<FakePlaces>,
        workspace: Entity<WorkspaceView>,
        cx: &'a mut VisualTestContext,
    }

    impl<'a> Test<'a> {
        /// Starts in `C:\` with the folders `a`, `b` and `c`.
        fn new(cx: &'a mut TestAppContext) -> Self {
            cx.executor().allow_parking();
            cx.update(bind_keys);
            let source = Arc::new(FakeSource::default());
            source.set(r"C:\", Answer::names(&["a\\", "b\\", "c\\", "note"]));
            source.set(r"C:\a", Answer::names(&["a1", "a2"]));
            source.set(r"C:\b", Answer::names(&["b1"]));
            source.set(r"C:\c", Answer::names(&["c1"]));
            let watch = Arc::new(FakeWatch::default());
            let disk = Arc::new(FakeDisk::new());
            for file in [r"C:\a\a1", r"C:\a\a2", r"C:\b\b1", r"C:\c\c1", r"C:\note"] {
                disk.file(file, file);
            }
            let clipboard = Arc::new(FakeClipboard::default());
            let previews = Arc::new(FakePreview::default());
            let sounds = Arc::new(FakeSound::default());
            let tools = Arc::new(FakeTools::new(true));
            let places = Arc::new(FakePlaces::default());
            places.set(
                PlaceGroup::Drives,
                &[("Windows (C:)", r"C:\"), ("Data (D:)", r"D:\")],
            );
            let services = Services {
                lister: Lister::new(source.clone()),
                finder: Finder::new(source.clone()),
                watcher: Watcher::new(watch.clone()),
                names: Arc::new(Plain),
                opener: Arc::new(Plain),
                dates: Arc::new(Plain),
                icons: Arc::new(FakeIcons::default()),
                jobs: Jobs::new(disk.clone(), disk.clone()),
                clipboard: clipboard.clone(),
                previews: previews.clone(),
                sounds: sounds.clone(),
                tools: tools.clone(),
                places: places.clone(),
            };
            let (workspace, cx) = cx.add_window_view(|window, cx| {
                WorkspaceView::new(services, folder(r"C:\"), window, cx)
            });
            let mut test = Self {
                source,
                watch,
                disk,
                clipboard,
                previews,
                sounds,
                tools,
                places,
                workspace,
                cx,
            };
            test.ready();
            test.until("places", |workspace, cx| {
                workspace.places.read(cx).group(PlaceGroup::Drives).count() == 2
            });
            test
        }

        fn until(&mut self, what: &str, condition: impl Fn(&WorkspaceView, &App) -> bool) {
            let start = Instant::now();
            loop {
                self.cx.run_until_parked();
                if self.workspace.read_with(self.cx, &condition) {
                    return;
                }
                assert!(start.elapsed() < Duration::from_secs(10), "{what}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn ready(&mut self) {
            self.until("ready", |workspace, cx| {
                browser(workspace, cx).status() == Status::Ready
            });
        }

        fn keys(&mut self, keys: &str) {
            for key in keys.split(' ') {
                self.cx.simulate_keystrokes(key);
                self.ready();
            }
        }

        fn go(&mut self, path: &str) {
            self.keys("ctrl-l");
            self.cx.simulate_input(path);
            self.keys("enter");
        }

        /// The tabs of each pane; the active ones in brackets.
        fn tabs(&mut self) -> Vec<String> {
            self.workspace.read_with(self.cx, |workspace, cx| {
                let pane = |pane: &Pane| {
                    let names = pane.tabs.iter().enumerate().map(|(ix, tab)| {
                        let name = workspace
                            .places
                            .read(cx)
                            .name(tab.view.read(cx).location(cx));
                        if ix == pane.tabs.active_ix() {
                            format!("[{name}]")
                        } else {
                            name.to_string()
                        }
                    });
                    names.collect::<Vec<_>>().join(" ")
                };
                workspace.panes.iter().map(pane).collect()
            })
        }

        fn active_pane(&mut self) -> usize {
            self.workspace
                .read_with(self.cx, |workspace, _| workspace.active)
        }

        /// Presses and lets go, which is what a button waits for.
        fn press(&mut self, key: &'static str) {
            let keystroke = Keystroke::parse(key).unwrap();
            self.cx.simulate_keystrokes(key);
            self.cx.simulate_event(KeyUpEvent { keystroke });
            self.cx.run_until_parked();
        }

        /// What the strip says about each job.
        fn jobs(&mut self) -> Vec<String> {
            self.workspace.read_with(self.cx, |workspace, cx| {
                let jobs = workspace.jobs.read(cx).iter();
                jobs.map(|job| match &job.state {
                    State::Ended(summary) => text::ended(&job.request, summary),
                    _ => format!("{}...", text::job(&job.request)),
                })
                .collect()
            })
        }

        fn idle(&mut self) {
            self.cx.run_until_parked();
            self.until("the clipboard and the jobs", |workspace, cx| {
                workspace.clip_work.is_ready() && workspace.jobs.read(cx).running() == 0
            });
        }

        fn is_ticking(&mut self) -> bool {
            self.workspace.read_with(self.cx, |workspace, cx| {
                workspace.jobs.read(cx).is_ticking()
            })
        }

        fn question(&mut self) -> Option<Prompt> {
            self.workspace.read_with(self.cx, |workspace, cx| {
                let (_, question) = workspace.asking.as_ref()?;
                Some(question.read(cx).prompt().clone())
            })
        }

        fn asked(&mut self) -> Prompt {
            self.until("a question", |workspace, _| workspace.asking.is_some());
            self.question().unwrap()
        }

        /// The names that are chosen in the active list.
        fn chosen(&mut self) -> Vec<String> {
            self.workspace.read_with(self.cx, |workspace, cx| {
                let chosen = browser(workspace, cx).chosen();
                chosen.iter().map(|path| text::name(path)).collect()
            })
        }

        /// What is marked in the field for a name, all it holds, and what is wrong with it.
        fn name_field(&mut self) -> Option<(String, String, Option<String>)> {
            self.workspace.read_with(self.cx, |workspace, cx| {
                workspace.active_view().read(cx).naming_for_tests(cx)
            })
        }

        fn notice(&mut self) -> Option<Notice> {
            self.workspace.read_with(self.cx, |workspace, cx| {
                browser(workspace, cx).notice().cloned()
            })
        }

        /// What a preview shows: the name of a file and what is below it.
        fn preview_in(
            &mut self,
            preview: fn(&WorkspaceView) -> Option<&Entity<PreviewView>>,
        ) -> Option<(String, String)> {
            self.workspace.read_with(self.cx, |workspace, cx| {
                let preview = preview(workspace)?.read(cx);
                let content = match &preview.content {
                    Content::Reading { .. } => "...".to_owned(),
                    Content::Text(text) => text.file.lines.join("|"),
                    Content::Picture {
                        pages: Some(pages), ..
                    } => text::first_page(*pages),
                    Content::Picture { original, .. } => text::pixels(*original),
                    Content::Movie(film) => {
                        format!("movie {}", text::clock(film.read(cx).facts.length))
                    }
                    Content::Nothing(reason) => format!("{reason:?}"),
                };
                Some((preview.about.as_ref()?.name.clone(), content))
            })
        }

        /// What the preview on top of the list shows.
        fn preview(&mut self) -> Option<(String, String)> {
            self.preview_in(|workspace| workspace.preview.as_ref())
        }

        /// What the preview beside the list shows.
        fn beside(&mut self) -> Option<(String, String)> {
            self.preview_in(|workspace| workspace.beside.as_ref())
        }

        fn wait_for_preview(&mut self, name: &str, content: &str) {
            self.wait_for(Self::preview, name, content);
        }

        fn wait_beside(&mut self, name: &str, content: &str) {
            self.wait_for(Self::beside, name, content);
        }

        fn wait_for(
            &mut self,
            preview: fn(&mut Self) -> Option<(String, String)>,
            name: &str,
            content: &str,
        ) {
            let wanted = Some((name.to_owned(), content.to_owned()));
            let start = Instant::now();
            loop {
                self.cx.run_until_parked();
                let shown = preview(self);
                if shown == wanted {
                    return;
                }
                let is_late = start.elapsed() > Duration::from_secs(10);
                assert!(!is_late, "{shown:?} instead of {wanted:?}");
                // Real time passes for the files, and this one for the window.
                self.cx.executor().advance_clock(Duration::from_millis(10));
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// The names in the active list; the selected one in brackets.
        fn shown(&mut self) -> Vec<String> {
            self.workspace
                .read_with(self.cx, |workspace, cx| shown(browser(workspace, cx)))
        }
    }

    fn browser<'a>(workspace: &WorkspaceView, cx: &'a App) -> &'a Browser {
        workspace.active_view().read(cx).browser.read(cx)
    }

    fn shown(browser: &Browser) -> Vec<String> {
        let name = |position| browser.entry(position).unwrap().display_name();
        (0..browser.len())
            .map(|position| {
                if browser.focused() == Some(position) {
                    format!("[{}]", name(position))
                } else {
                    name(position)
                }
            })
            .collect()
    }

    #[gpui::test]
    fn tabs_open_close_and_come_back(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("ctrl-t");
        assert_eq!(test.tabs(), ["a [a]"]);
        test.go(r"C:\b");
        assert_eq!(test.cx.window_title().as_deref(), Some("b"));
        test.keys("ctrl-tab");
        assert_eq!(test.tabs(), ["[a] b"]);
        assert_eq!(test.cx.window_title().as_deref(), Some("a"));
        test.keys("ctrl-shift-tab");
        assert_eq!(test.tabs(), ["a [b]"]);

        test.keys("ctrl-w");
        assert_eq!(test.tabs(), ["[a]"]);
        assert_eq!(test.shown(), ["a1", "a2"]);
        test.keys("ctrl-shift-t");
        assert_eq!(test.tabs(), ["a [b]"]);
        assert_eq!(test.shown(), ["b1"]);
        // There is no other closed tab.
        test.keys("ctrl-shift-t ctrl-1 ctrl-9");
        assert_eq!(test.tabs(), ["[a] b"]);
        test.keys("ctrl-2");
        assert_eq!(test.tabs(), ["a [b]"]);
    }

    #[gpui::test]
    fn a_folder_opens_in_another_tab(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.keys("down down ctrl-enter");
        assert_eq!(test.tabs(), ["Windows (C:) [b]"]);
        assert_eq!(test.shown(), ["b1"]);
        // A file has no tab of its own.
        test.keys("home ctrl-enter");
        assert_eq!(test.tabs(), ["Windows (C:) [b]"]);
    }

    #[gpui::test]
    fn a_tab_keeps_what_one_did_there(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let names: Vec<_> = (0..500).map(|ix| format!("x{ix:03}")).collect();
        let mut names: Vec<_> = names.iter().map(String::as_str).collect();
        names.push("y");
        test.source.set(r"C:\a", Answer::names(&names));
        test.go(r"C:\a");
        test.keys("ctrl-f");
        test.cx.simulate_input("x");
        test.keys("enter end");
        let place = |workspace: &WorkspaceView, cx: &App| {
            let view = workspace.active_view().read(cx);
            view.scroll.0.borrow().base_handle.offset().y
        };
        let before = test.workspace.read_with(test.cx, place);
        assert!(before < px(-1000.0), "{before:?}");

        test.keys("ctrl-t");
        assert_eq!(test.shown().len(), 501);
        test.keys("ctrl-tab");
        assert_eq!(test.shown().len(), 500);
        assert_eq!(test.shown()[499], "[x499]");
        assert_eq!(test.workspace.read_with(test.cx, place), before);
    }

    #[gpui::test]
    fn letters_go_to_the_tab_that_is_shown(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("ctrl-t alt-up");
        // This Backspace could still turn into a letter of an input method.
        test.cx.simulate_input("b");
        test.cx.executor().advance_clock(Duration::from_secs(3));
        test.cx.simulate_keystrokes("backspace");
        test.keys("ctrl-tab");
        test.cx.simulate_input("a2");
        test.cx.executor().advance_clock(Duration::from_secs(1));
        test.ready();
        assert_eq!(test.shown(), ["a1", "[a2]"]);
        test.keys("ctrl-tab");
        assert_eq!(test.tabs(), ["a [Windows (C:)]"]);
        assert_eq!(test.shown(), ["a", "[b]", "c", "note"]);

        // A half-typed address waits for its tab.
        test.keys("ctrl-l");
        test.cx.simulate_input(r"C:\");
        test.keys("ctrl-tab ctrl-tab");
        test.cx.simulate_input("c");
        test.keys("enter");
        assert_eq!(test.shown(), ["c1"]);
    }

    #[gpui::test]
    fn a_tab_that_waits_for_a_server_closes_at_once(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let gate = Gate::default();
        test.source.set(
            r"\\dead\x\",
            Answer::names(&["x"]).then(&["y"]).behind(&gate),
        );
        test.keys("ctrl-t ctrl-l");
        test.cx.simulate_input(r"\\dead\x\");
        test.cx.simulate_keystrokes("enter");
        test.until("the read", |workspace, cx| {
            browser(workspace, cx).status() == Status::Loading
        });
        let start = Instant::now();
        while !test.source.calls().contains(&folder(r"\\dead\x\")) {
            test.cx.run_until_parked();
            assert!(start.elapsed() < Duration::from_secs(5));
        }

        test.keys("ctrl-w");
        assert_eq!(test.tabs(), ["[Windows (C:)]"]);
        assert_eq!(test.source.broken_off(), 0);
        gate.allow(1);
        while test.source.broken_off() == 0 {
            test.cx.run_until_parked();
            assert!(start.elapsed() < Duration::from_secs(5), "still reading");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[gpui::test]
    fn tabs_left_long_ago_give_back_their_memory(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let names: Vec<_> = (0..60_000).map(|ix| format!("f{ix:05}")).collect();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        for path in [r"C:\a", r"C:\b", r"C:\c"] {
            test.source.set(path, Answer::names(&names));
        }
        test.go(r"C:\a");
        test.keys("end up");
        let place = |workspace: &WorkspaceView, cx: &App| {
            let view = workspace.active_view().read(cx);
            view.scroll.0.borrow().base_handle.offset().y
        };
        let before = test.workspace.read_with(test.cx, place);
        test.keys("ctrl-t");
        test.go(r"C:\b");
        test.keys("ctrl-t");
        test.go(r"C:\c");
        test.keys("ctrl-t");
        test.go(r"C:\");
        let totals = |workspace: &WorkspaceView, cx: &App| -> Vec<_> {
            let tabs = workspace.panes[0].tabs.iter();
            tabs.map(|tab| tab.view.read(cx).browser.read(cx).total())
                .collect()
        };
        test.until("less memory", |workspace, cx| {
            totals(workspace, cx) == [0, 0, 60_000, 4]
        });

        test.keys("ctrl-1");
        assert_eq!(
            test.workspace.read_with(test.cx, |workspace, cx| {
                let browser = browser(workspace, cx);
                (browser.len(), browser.focused())
            }),
            (60_000, Some(59_998))
        );
        assert_eq!(test.workspace.read_with(test.cx, place), before);
    }

    #[gpui::test]
    fn a_second_pane_comes_and_goes(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("ctrl-\\");
        assert_eq!(test.tabs(), ["[a]", "[a]"]);
        assert_eq!(test.active_pane(), 1);
        test.go(r"C:\b");
        test.keys("ctrl-t");
        test.go(r"C:\c");
        assert_eq!(test.tabs(), ["[a]", "b [c]"]);

        test.keys("f6 ctrl-\\");
        assert_eq!(test.tabs(), ["[a]"]);
        assert_eq!(test.shown(), ["a1", "a2"]);
        test.keys("ctrl-shift-t ctrl-shift-t");
        assert_eq!(test.tabs(), ["a c [b]"]);
        // Without a second pane there is nowhere to go.
        test.keys("f6");
        assert_eq!(test.active_pane(), 0);
    }

    #[gpui::test]
    fn keys_reach_only_the_active_pane(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("ctrl-\\ f6");
        test.cx.simulate_input("a2");
        assert_eq!(test.shown(), ["a1", "[a2]"]);
        test.keys("f6");
        assert_eq!(test.shown(), ["a1", "a2"]);

        test.keys("ctrl-f");
        test.cx.simulate_input("a1");
        test.ready();
        assert_eq!(test.shown(), ["a1"]);
        test.keys("f6 escape f5");
        assert_eq!(test.shown(), ["a1", "[a2]"]);
        test.keys("f6");
        assert_eq!(test.shown(), ["a1"]);

        // A click goes to the pane it hits, wherever in it.
        test.cx
            .simulate_click(point(px(250.0), px(300.0)), Modifiers::default());
        test.ready();
        assert_eq!(test.active_pane(), 0);
        test.keys("home");
        assert_eq!(test.shown(), ["[a1]", "a2"]);
    }

    #[gpui::test]
    fn both_panes_notice_a_new_file(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("down ctrl-\\ end");
        let start = Instant::now();
        while test.watch.running().len() != 2 {
            test.cx.run_until_parked();
            assert!(start.elapsed() < Duration::from_secs(5));
        }
        test.source.set(r"C:\a", Answer::names(&["a0", "a1", "a2"]));
        test.watch.report(r"C:\a", Change::Changed);
        test.until("both", |workspace, cx| {
            let lists = workspace.panes.iter();
            lists
                .map(|pane| shown(pane.view().read(cx).browser.read(cx)))
                .eq([["a0", "[a1]", "a2"], ["a0", "a1", "[a2]"]])
        });
    }

    #[gpui::test]
    fn the_last_tab_takes_its_pane_and_then_the_window_along(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.keys("ctrl-\\");
        test.go(r"C:\b");
        test.keys("ctrl-w");
        assert_eq!(test.tabs(), ["[Windows (C:)]"]);
        test.keys("down");
        assert_eq!(test.shown(), ["[a]", "b", "c", "note"]);

        assert_eq!(test.cx.windows().len(), 1);
        test.cx.simulate_keystrokes("ctrl-w");
        assert_eq!(test.cx.windows().len(), 0);
    }

    #[gpui::test]
    fn delete_starts_a_recycle_job_with_what_is_chosen(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        // Nothing is chosen yet.
        test.keys("delete");
        assert_eq!(test.jobs(), [""; 0]);
        test.keys("ctrl-a delete");
        test.idle();
        assert_eq!(
            test.disk.recycled(),
            [PathBuf::from(r"C:\a\a1"), PathBuf::from(r"C:\a\a2")]
        );
        assert_eq!(test.jobs(), ["Đã bỏ 2 mục vào Thùng rác"]);

        // What the filter hides is not meant.
        test.go(r"C:\b");
        test.source.set(r"C:\b", Answer::names(&["b1", "x"]));
        test.keys("f5 ctrl-a ctrl-f");
        test.cx.simulate_input("x");
        test.ready();
        test.keys("enter delete");
        test.idle();
        assert_eq!(test.disk.recycled().len(), 2);
        let failed = "Không làm được: Bỏ x vào Thùng rác, 1 mục lỗi";
        assert_eq!(test.jobs(), [failed]);

        // That stays to be read, until someone takes it away.
        test.keys("escape home delete");
        test.idle();
        assert_eq!(test.jobs(), [failed, "Đã bỏ 1 mục vào Thùng rác"]);
    }

    #[gpui::test]
    fn keys_in_a_text_field_do_not_touch_files(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        for field in ["ctrl-f", "ctrl-l"] {
            test.keys("ctrl-a");
            test.keys(field);
            test.keys("delete shift-delete ctrl-c ctrl-x ctrl-v ctrl-shift-c ctrl-shift-x");
            test.idle();
            assert_eq!(test.jobs(), [""; 0], "{field}");
            assert_eq!(test.clipboard.clip(), None, "{field}");
            assert_eq!(test.question(), None, "{field}");
            test.keys("escape");
        }
    }

    #[gpui::test]
    fn the_drive_page_offers_no_operations(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.clipboard
            .put(&[r"C:\note".into()], Intent::Copy)
            .unwrap();
        test.source.set_drives(Answer::names(&["C:", "D:"]));
        test.keys("alt-up ctrl-a delete shift-delete ctrl-x");
        test.idle();
        assert_eq!(test.clipboard.clip().unwrap().ticket, 1);
        test.keys("ctrl-v");
        test.idle();
        assert_eq!(test.notice(), Some(Notice::NoFolder));
        assert_eq!(test.jobs(), [""; 0]);
    }

    #[gpui::test]
    fn shift_delete_asks_and_enter_keeps_the_files(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        let before = test.disk.tree();
        for no in ["enter", "space", "escape"] {
            test.keys("home shift-delete");
            let prompt = test.asked();
            assert_eq!(prompt.title, "Xóa hẳn a1?");
            assert_eq!(prompt.buttons[0].label, "Không xóa");
            test.press(no);
            test.idle();
            assert_eq!(test.question(), None);
            assert_eq!(test.disk.tree(), before);
            assert_eq!(test.jobs(), [""; 0], "{no}");
        }
        test.keys("ctrl-a shift-delete");
        assert_eq!(test.asked().title, "Xóa hẳn 2 mục?");
        test.press("tab");
        test.press("enter");
        test.idle();
        assert_eq!(test.jobs(), ["Đã xóa hẳn 2 mục"]);
        assert_ne!(test.disk.tree(), before);
        assert_eq!(test.disk.recycled(), [""; 0].map(PathBuf::from));
    }

    #[gpui::test]
    fn a_question_keeps_the_keyboard(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("home shift-delete");
        test.asked();
        for key in ["ctrl-a", "ctrl-t", "delete", "backspace", "ctrl-w", "f6"] {
            test.press(key);
        }
        test.cx.simulate_input("a2");
        // A click beside the box reaches nothing below it.
        test.cx
            .simulate_click(point(px(250.0), px(300.0)), Modifiers::default());
        assert_eq!(test.tabs(), [r"[a]"]);
        assert_eq!(test.shown(), ["[a1]", "a2"]);
        assert_eq!(test.jobs(), ["Xóa hẳn a1..."]);
        test.press("escape");
        test.idle();
        test.keys("down");
        assert_eq!(test.shown(), ["a1", "[a2]"]);

        // One who was typing goes on typing.
        test.disk.have_no_bin("C:");
        let gate = Gate::default();
        let wait = gate.clone();
        test.disk.before("recycle", move || wait.pass());
        test.keys("delete ctrl-f");
        test.cx.simulate_input("a");
        gate.allow(1);
        test.asked();
        test.cx.simulate_input("b");
        test.press("enter");
        test.idle();
        test.cx.simulate_input("2");
        test.ready();
        assert_eq!(test.shown(), ["[a2]"]);
    }

    #[gpui::test]
    fn delete_pressed_twice_deletes_once(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        let gate = Gate::default();
        let wait = gate.clone();
        test.disk.before("recycle", move || wait.pass());
        let running = |workspace: &WorkspaceView, cx: &App| workspace.jobs.read(cx).running();
        test.keys("home delete delete");
        assert_eq!(test.workspace.read_with(test.cx, running), 1);
        // What is not on its way yet still goes.
        test.keys("ctrl-a delete");
        assert_eq!(test.workspace.read_with(test.cx, running), 2);
        gate.allow(1);
        test.idle();
        assert_eq!(
            test.disk.recycled(),
            [PathBuf::from(r"C:\a\a1"), PathBuf::from(r"C:\a\a2")]
        );
        assert_eq!(
            test.jobs(),
            ["Đã bỏ 1 mục vào Thùng rác", "Đã bỏ 1 mục vào Thùng rác"]
        );
    }

    #[gpui::test]
    fn copy_to_the_other_pane_uses_its_active_tab(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("home ctrl-shift-c");
        assert_eq!(test.notice(), Some(Notice::NoOtherPane));
        assert_eq!(test.jobs(), [""; 0]);

        test.keys("ctrl-\\");
        test.go(r"C:\b");
        test.keys("ctrl-t");
        test.go(r"C:\c");
        test.keys("f6 home ctrl-shift-c");
        test.idle();
        assert_eq!(test.jobs(), [r"Đã chép 1 mục sang C:\c"]);
        test.keys("end ctrl-shift-x");
        test.idle();
        assert_eq!(test.jobs(), [r"Đã chuyển 1 mục sang C:\c"]);
        let tree = test.disk.tree();
        for (path, is_there) in [
            (r"C:\a\a1", true),
            (r"C:\a\a2", false),
            (r"C:\c\a1", true),
            (r"C:\c\a2", true),
            (r"C:\b\a1", false),
        ] {
            let is_found = tree.iter().any(|line| line.starts_with(path));
            assert_eq!(is_found, is_there, "{path} in {tree:?}");
        }
    }

    #[gpui::test]
    fn what_is_cut_is_pasted_once(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("home ctrl-x");
        test.clipboard.refuse_to_clear();
        test.go(r"C:\b");
        // As fast as one can.
        test.cx.simulate_keystrokes("ctrl-v ctrl-v");
        test.idle();
        assert_eq!(test.jobs(), [r"Đã chuyển 1 mục sang C:\b"]);
        assert_eq!(test.notice(), Some(Notice::NothingToPaste));

        // Something else may have the name by now.
        test.disk.file(r"C:\a\a1", "new");
        test.keys("ctrl-v");
        test.idle();
        assert!(
            test.disk
                .tree()
                .iter()
                .any(|line| line.starts_with(r"C:\a\a1"))
        );

        // A copy can be pasted as often as one likes.
        test.go(r"C:\a");
        test.keys("end ctrl-c");
        test.go(r"C:\b");
        test.keys("ctrl-v");
        test.idle();
        test.keys("ctrl-v");
        test.asked();
        test.press("enter");
        test.idle();
        let copies = test.disk.tree();
        let copies = copies.iter().filter(|line| line.starts_with(r"C:\b\a2"));
        assert_eq!(copies.count(), 2);
    }

    #[gpui::test]
    fn a_busy_clipboard_is_no_secret(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.clipboard.set_busy(true);
        for key in ["ctrl-c", "ctrl-v"] {
            test.keys("home");
            test.keys(key);
            test.idle();
            assert_eq!(test.notice(), Some(Notice::Clipboard(ClipError::Busy)));
        }
        test.clipboard.set_busy(false);
        test.keys("ctrl-v");
        test.idle();
        assert_eq!(test.notice(), Some(Notice::NothingToPaste));
    }

    #[gpui::test]
    fn pasted_files_are_chosen_afterwards(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"C:\b", Answer::names(&["b0", "b1"]));
        test.go(r"C:\a");
        test.keys("ctrl-a ctrl-c");
        test.idle();
        for (during, after, seconds, chosen) in [
            ("f5", "f5", 0, ["a1", "a2"].as_slice()),
            // The person went on to something else.
            ("end", "f5", 0, &["b1"]),
            ("f5", "end", 0, &["b1"]),
            // Whoever makes these files now, they are not the pasted ones.
            ("f5", "f5", 6, &["b0"]),
        ] {
            let gate = Gate::default();
            let wait = gate.clone();
            test.disk.before("copy", move || wait.pass());
            test.go(r"C:\b");
            test.keys("home ctrl-v");
            test.until("the paste", |workspace, cx| {
                workspace.jobs.read(cx).running() == 1
            });
            test.keys(during);
            gate.allow(9);
            test.idle();
            test.keys(after);
            // They show up only now.
            let later = Duration::from_secs(seconds);
            test.cx.executor().advance_clock(later);
            let all = Answer::names(&["a1", "a2", "b0", "b1"]);
            test.source.set(r"C:\b", all);
            test.keys("f5");
            test.until("the new files", |workspace, cx| {
                browser(workspace, cx).len() == 4
            });
            assert_eq!(test.chosen(), chosen, "{during}, {after}, {seconds} s");
            if chosen.len() == 2 {
                assert_eq!(test.shown()[0], "[a1]");
            }

            test.source.set(r"C:\b", Answer::names(&["b0", "b1"]));
            for gone in [r"C:\b\a1", r"C:\b\a2"] {
                test.disk.take(gone);
            }
            test.go(r"C:\a");
        }
    }

    #[gpui::test]
    fn rename_marks_the_name_without_its_extension(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(
            r"C:\a",
            Answer::names(&[".git", "Báo cáo.txt", "README", "v1.0\\"]),
        );
        test.go(r"C:\a");
        for (key, marked) in [
            ("home", "v1.0"),
            ("down", ".git"),
            ("down", "Báo cáo"),
            ("down", "README"),
        ] {
            test.keys(key);
            test.keys("f2");
            assert_eq!(test.name_field().unwrap().0, marked);
            test.keys("escape");
            assert_eq!(test.name_field(), None);
        }
        // Without a chosen row there is nothing to rename.
        test.keys("ctrl-space f2");
        assert_eq!(test.name_field(), None);
    }

    #[gpui::test]
    fn a_refused_name_stays_in_the_field(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        let before = test.disk.tree();
        for how in ["f2", "ctrl-shift-n"] {
            test.keys("home");
            test.keys(how);
            for (name, reason) in [
                ("CON", "Windows giữ tên này cho thiết bị"),
                ("a:b", "Tên không được có các ký tự"),
                ("a.", "Tên không được kết thúc bằng"),
                ("a ", "Tên không được kết thúc bằng"),
            ] {
                test.keys("ctrl-a");
                test.cx.simulate_input(name);
                test.keys("enter down");
                let (_, text, problem) = test.name_field().unwrap();
                assert_eq!(text, name);
                assert!(problem.unwrap().starts_with(reason), "{name}");
            }
            // Correcting it takes the reason away.
            test.cx.simulate_input("x");
            assert_eq!(test.name_field().unwrap().2, None);
            test.keys("escape");
        }
        assert_eq!(test.disk.tree(), before);
        assert_eq!(test.jobs(), [""; 0]);
    }

    #[gpui::test]
    fn a_name_is_given_and_chosen(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        // Only the case changes, which is not the same name twice.
        test.keys("home f2");
        test.cx.simulate_input("A1");
        test.keys("enter");
        test.idle();
        assert_eq!(test.name_field(), None);
        test.source.set(r"C:\a", Answer::names(&["A1", "a2"]));
        test.watch.report(r"C:\a", Change::Changed);
        test.until("the new name", |workspace, cx| {
            shown(browser(workspace, cx)) == ["[A1]", "a2"]
        });
        assert_eq!(test.chosen(), ["A1"]);

        test.source
            .set(r"C:\a", Answer::names(&["A1", "Thư mục mới\\", "a2"]));
        test.keys("f5 ctrl-shift-n");
        assert_eq!(test.name_field().unwrap().0, "Thư mục mới (2)");
        test.cx.simulate_input("Ảnh");
        test.keys("enter");
        test.idle();
        let tree = test.disk.tree().join("\n");
        assert!(tree.contains(r"C:\a\A1"), "{tree}");
        assert!(tree.contains(r"C:\a\Ảnh"), "{tree}");
        // It went well, so nobody has to hear of it.
        assert_eq!(test.jobs(), [""; 0]);
        test.keys("end");
        assert_eq!(test.chosen(), ["a2"]);
    }

    #[gpui::test]
    fn a_taken_name_is_not_replaced(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        let before = test.disk.tree();
        for how in ["f2", "ctrl-shift-n"] {
            test.keys("home");
            test.keys(how);
            test.keys("ctrl-a");
            test.cx.simulate_input("A2");
            test.keys("enter");
            test.idle();
            assert_eq!(test.question(), None);
            let (_, name, problem) = test.name_field().unwrap();
            assert_eq!(name, "A2");
            assert_eq!(problem.as_deref(), Some("tên này đã có"));
            test.keys("escape");
        }
        assert_eq!(test.disk.tree(), before);
    }

    #[gpui::test]
    fn a_refresh_does_not_close_the_field(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("home f2");
        test.cx.simulate_input("new");
        test.source.set(r"C:\a", Answer::names(&["a0", "a1", "a2"]));
        test.watch.report(r"C:\a", Change::Changed);
        test.until("the change", |workspace, cx| {
            browser(workspace, cx).len() == 3
        });
        test.cx.simulate_input("er");
        assert_eq!(test.name_field().unwrap().1, "newer");
        // Another tab has the keyboard for a while.
        test.keys("ctrl-t ctrl-tab");
        test.cx.simulate_input("!");
        assert_eq!(test.name_field().unwrap().1, "newer!");

        test.source.set(r"C:\a", Answer::names(&["a0", "a2"]));
        test.watch.report(r"C:\a", Change::Changed);
        test.until("the end of it", |workspace, cx| {
            browser(workspace, cx).len() == 2
        });
        assert_eq!(test.name_field(), None);
        let name = "a1".to_owned();
        assert_eq!(test.notice(), Some(Notice::Gone { name }));
        test.keys("home");
        assert_eq!(test.shown(), ["[a0]", "a2"]);
    }

    #[gpui::test]
    fn an_unfinished_composition_is_not_submitted(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("home f2");
        let compose = |workspace: &mut WorkspaceView,
                       window: &mut Window,
                       cx: &mut Context<WorkspaceView>| {
            let view = workspace.active_view().clone();
            let field = view.read(cx).name_field_for_tests().unwrap();
            field.update(cx, |field, cx| {
                field.replace_and_mark_text_in_range(None, "tiế", None, window, cx);
            });
        };
        test.workspace.update_in(test.cx, compose);
        test.keys("enter");
        test.idle();
        assert_eq!(test.name_field().unwrap().1, "tiế");
        assert!(
            test.disk
                .tree()
                .iter()
                .any(|line| line.starts_with(r"C:\a\a1"))
        );
        test.keys("enter");
        test.idle();
        assert_eq!(test.name_field(), None);
        assert!(
            test.disk
                .tree()
                .iter()
                .any(|line| line.starts_with(r"C:\a\tiế"))
        );
    }

    #[gpui::test]
    fn a_name_that_comes_too_late_is_told(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        let gate = Gate::default();
        let wait = gate.clone();
        test.disk.before("rename", move || wait.pass());
        test.disk.lock(r"C:\a\a1");
        test.keys("home f2");
        test.cx.simulate_input("x");
        test.keys("enter enter");
        let running = |workspace: &WorkspaceView, cx: &App| workspace.jobs.read(cx).running();
        assert_eq!(test.workspace.read_with(test.cx, running), 1);
        // The list may show the new name before the answer comes.
        test.source.set(r"C:\a", Answer::names(&["a2", "x"]));
        test.watch.report(r"C:\a", Change::Changed);
        test.until("the new name", |workspace, cx| {
            shown(browser(workspace, cx)) == ["a2", "x"]
        });
        assert_eq!(test.name_field().unwrap().1, "x");
        assert_eq!(test.notice(), None);
        test.keys("escape");
        assert_eq!(test.name_field(), None);
        gate.allow(1);
        test.idle();
        let (name, error) = ("x".to_owned(), OpError::InUse);
        assert_eq!(test.notice(), Some(Notice::NotNamed { name, error }));
    }

    #[gpui::test]
    fn retry_runs_only_the_failed_items(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("ctrl-a ctrl-c");
        test.go(r"C:\b");
        test.disk.lock(r"C:\a\a2");
        test.keys("ctrl-v");
        test.idle();
        assert_eq!(test.jobs(), [r"Đã chép 1 mục sang C:\b, 1 mục lỗi"]);

        // The first button shows what went wrong.
        test.press("tab");
        test.press("enter");
        let prompt = test.asked();
        assert_eq!(prompt.lines, [r"C:\a\a2: chương trình khác đang dùng"]);
        test.press("enter");
        assert_eq!(test.question(), None);

        test.disk.unlock();
        test.press("tab");
        test.press("tab");
        test.press("enter");
        test.idle();
        assert_eq!(test.jobs(), [r"Đã chép 1 mục sang C:\b"]);
        let tree = test.disk.tree();
        let copies = tree.iter().filter(|line| line.starts_with(r"C:\b\a"));
        assert_eq!(copies.count(), 2, "{tree:?}");
        // The button is gone, and the list has the keyboard again.
        test.keys("home");
        assert_eq!(test.shown(), ["[b1]"]);
    }

    #[gpui::test]
    fn a_job_can_be_held_and_stopped(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let gate = Gate::default();
        let wait = gate.clone();
        test.disk.before("copy", move || wait.pass());
        assert!(!test.is_ticking());
        test.go(r"C:\a");
        test.keys("home ctrl-c");
        test.idle();
        test.keys("ctrl-v");
        test.until("the job", |workspace, cx| {
            workspace.jobs.read(cx).running() == 1
        });
        assert!(test.is_ticking());
        test.press("tab");
        test.press("enter");
        test.cx.executor().advance_clock(Duration::from_secs(1));
        test.cx.run_until_parked();
        assert!(!test.is_ticking());
        let is_paused = |workspace: &WorkspaceView, cx: &App| {
            let jobs = workspace.jobs.read(cx);
            jobs.iter().any(|job| job.control.is_paused())
        };
        assert!(test.workspace.read_with(test.cx, is_paused));

        test.press("enter");
        assert!(!test.workspace.read_with(test.cx, is_paused));
        assert!(test.is_ticking());
        test.press("shift-tab");
        test.press("enter");
        gate.allow(1);
        test.idle();
        test.cx.executor().advance_clock(Duration::from_secs(1));
        test.cx.run_until_parked();
        assert!(!test.is_ticking());
    }

    /// Windows would go on, whatever the button says.
    #[gpui::test]
    fn a_recycle_job_can_only_be_stopped(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let gate = Gate::default();
        let wait = gate.clone();
        test.disk.before("recycle", move || wait.pass());
        test.go(r"C:\a");
        test.keys("home delete");
        // The first button that the keyboard comes to.
        test.press("tab");
        test.press("enter");
        let is_stopped = |workspace: &WorkspaceView, cx: &App| {
            let jobs = workspace.jobs.read(cx);
            jobs.iter()
                .all(|job| job.control.is_stopped() && !job.control.is_paused())
        };
        assert!(test.workspace.read_with(test.cx, is_stopped));
        gate.allow(1);
        test.idle();
    }

    #[gpui::test]
    fn closing_with_a_running_job_asks(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let gate = Gate::default();
        let wait = gate.clone();
        test.disk.before("recycle", move || wait.pass());
        test.go(r"C:\a");
        test.keys("home delete");
        // Stopped any earlier, the job ends without waiting at the gate, and the window closes.
        let start = Instant::now();
        while !test
            .disk
            .calls()
            .iter()
            .any(|call| call.starts_with("recycle "))
        {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        assert!(!test.cx.simulate_close());
        assert_eq!(test.asked().title, "Còn 1 tác vụ đang chạy");
        test.press("enter");
        assert_eq!(test.question(), None);

        test.cx.simulate_keystrokes("ctrl-w");
        test.asked();
        test.press("tab");
        test.press("enter");
        assert_eq!(test.cx.windows().len(), 1);
        let is_stopped = |workspace: &WorkspaceView, cx: &App| {
            let mut jobs = workspace.jobs.read(cx).iter();
            jobs.all(|job| job.control.is_stopped())
        };
        assert!(test.workspace.read_with(test.cx, is_stopped));
        gate.allow(1);
        let start = Instant::now();
        while !test.cx.windows().is_empty() {
            test.cx.run_until_parked();
            assert!(start.elapsed() < Duration::from_secs(5));
        }
    }

    #[gpui::test]
    fn a_job_that_ends_meanwhile_answers_the_question(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let gate = Gate::default();
        let wait = gate.clone();
        test.disk.before("recycle", move || wait.pass());
        test.go(r"C:\a");
        // Something goes wrong, which the person has not seen yet.
        test.disk.take(r"C:\a\a1");
        test.keys("home delete");
        assert!(!test.cx.simulate_close());
        gate.allow(1);
        test.idle();
        assert_eq!(test.question(), None);
        assert_eq!(test.cx.windows().len(), 1);

        for key in ["tab", "tab", "tab", "enter"] {
            test.press(key);
        }
        assert_eq!(test.jobs(), [""; 0]);
        let wait = gate.clone();
        test.disk.before("recycle", move || wait.pass());
        test.keys("end delete");
        assert!(!test.cx.simulate_close());
        gate.allow(1);
        let start = Instant::now();
        while !test.cx.windows().is_empty() {
            test.cx.run_until_parked();
            assert!(start.elapsed() < Duration::from_secs(5));
        }
    }

    #[gpui::test]
    fn a_job_that_does_not_stop_cannot_hold_the_window(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let gate = Gate::default();
        let wait = gate.clone();
        test.disk.before("recycle", move || wait.pass());
        test.go(r"C:\a");
        test.keys("home delete");
        assert!(!test.cx.simulate_close());
        test.press("right");
        test.press("enter");
        test.cx.executor().advance_clock(FAREWELL);
        test.cx.run_until_parked();
        assert_eq!(test.cx.windows().len(), 0);
        gate.allow(1);
    }

    #[gpui::test]
    fn one_answer_can_stand_for_all(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.disk.file(r"C:\b\a1", "old 1");
        test.disk.file(r"C:\b\a2", "old 2");
        test.go(r"C:\a");
        test.keys("ctrl-a ctrl-c");
        test.go(r"C:\b");
        test.keys("ctrl-v");
        let prompt = test.asked();
        assert_eq!(prompt.title, r"a1 đã có trong C:\b");
        assert!(prompt.can_repeat);
        // Backwards to the box, then on to the second button.
        for key in ["shift-tab", "space", "tab", "tab", "enter"] {
            test.press(key);
        }
        test.idle();
        assert_eq!(test.question(), None);
        assert_eq!(
            test.jobs(),
            [r"Không có gì thay đổi: Chép 2 mục sang C:\b, 2 mục bỏ qua"]
        );
    }

    #[gpui::test]
    fn a_full_drive_asks_and_goes_on(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.disk.fail_at(3, Fault::Error(OpError::DiskFull));
        test.go(r"C:\a");
        test.keys("home ctrl-c");
        test.go(r"C:\b");
        test.keys("ctrl-v");
        assert_eq!(test.asked().title, "Ổ đĩa đã đầy");
        test.press("enter");
        test.idle();
        assert_eq!(test.jobs(), [r"Đã chép 1 mục sang C:\b"]);
    }

    impl Test<'_> {
        /// Opens the field and types, without waiting for anything to begin.
        fn type_search(&mut self, text: &str) {
            self.cx.simulate_keystrokes("ctrl-shift-f");
            self.cx.run_until_parked();
            self.cx.simulate_input(text);
            self.cx.run_until_parked();
        }

        /// Searches below the folder of the active tab and goes to the results.
        fn search(&mut self, text: &str) {
            self.type_search(text);
            self.keys("enter");
        }

        /// How often the source was asked for this folder.
        fn reads_of(&self, path: &str) -> usize {
            let calls = self.source.calls();
            calls.iter().filter(|call| **call == folder(path)).count()
        }

        fn wait(&mut self, time: u64) {
            let clock = self.cx.executor().clone();
            clock.advance_clock(Duration::from_millis(time));
            self.ready();
        }
    }

    #[gpui::test]
    fn typing_waits_before_it_searches(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.type_search("a");
        test.wait(100);
        test.cx.simulate_input("1");
        test.wait(100);
        test.cx.simulate_input(" ");
        test.wait(250);
        assert_eq!(test.reads_of(r"C:\a"), 0);
        test.wait(100);
        assert_eq!(test.reads_of(r"C:\a"), 1);
        assert_eq!(test.shown(), ["a1"]);
        // Without letters it is the folder again.
        test.keys("ctrl-a backspace");
        assert_eq!(test.shown().len(), 4);

        // A server is asked only when that is wanted.
        let server = r"\\máy\chung";
        test.source.set(server, Answer::names(&["x\\"]));
        test.source
            .set(r"\\máy\chung\x", Answer::names(&["ảnh.png"]));
        test.keys("escape");
        test.go(server);
        test.type_search("anh");
        test.wait(5000);
        assert_eq!(test.reads_of(r"\\máy\chung\x"), 0);
        test.keys("enter");
        assert_eq!(test.reads_of(r"\\máy\chung\x"), 1);
        assert_eq!(test.shown(), ["ảnh.png"]);
    }

    #[gpui::test]
    fn old_results_never_mix_with_new_ones(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let gate = Gate::default();
        let late = Answer::names(&["a1"]).then(&["a1 late"]).behind(&gate);
        test.source.set(r"C:\a", late);
        gate.allow(1);
        test.type_search("a1");
        test.cx.simulate_keystrokes("enter");
        test.until("the first result", |workspace, cx| {
            browser(workspace, cx).len() == 1
        });

        test.source.set(r"C:\a", Answer::names(&["a1", "a2"]));
        test.search("2");
        assert_eq!(test.shown(), ["a2"]);
        gate.allow(5);
        std::thread::sleep(Duration::from_millis(50));
        test.ready();
        assert_eq!(test.shown(), ["a2"]);
    }

    #[gpui::test]
    fn a_folder_and_its_file_are_deleted_once(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"C:\b", Answer::names(&["a0"]));
        test.disk.file(r"C:\b\a0", "");
        test.search("a");
        assert_eq!(test.shown(), ["a", "a0", "a1", "a2"]);
        test.keys("ctrl-a delete");
        test.idle();
        assert_eq!(
            test.disk.recycled(),
            [PathBuf::from(r"C:\a"), PathBuf::from(r"C:\b\a0")]
        );
        // What is gone does not stay among the results.
        test.source.set(r"C:\", Answer::names(&["b\\"]));
        test.source.set(r"C:\b", Answer::names(&["b1"]));
        test.keys("f5");
        assert_eq!(test.shown(), [""; 0]);
    }

    #[gpui::test]
    fn results_follow_what_a_job_did(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.search("a1");
        let source = Arc::clone(&test.source);
        test.disk.before("recycle", move || {
            source.set(r"C:\a", Answer::names(&["a2"]));
        });
        test.keys("home delete");
        test.idle();
        test.until("a new search", |workspace, cx| {
            browser(workspace, cx).len() == 0
        });
    }

    #[gpui::test]
    fn two_files_of_one_name_are_both_copied(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"C:\a", Answer::names(&["same"]));
        test.source.set(r"C:\b", Answer::names(&["same"]));
        test.disk.file(r"C:\a\same", "from a");
        test.disk.file(r"C:\b\same", "from b");
        test.search("same");
        test.keys("ctrl-a ctrl-c escape");
        test.idle();
        test.go(r"C:\c");
        test.keys("ctrl-v");
        test.idle();
        assert_eq!(test.jobs(), [r"Đã chép 2 mục sang C:\c"]);
        let tree = test.disk.tree();
        let copies = tree.iter().filter(|line| line.starts_with(r"C:\c\same"));
        let mut contents: Vec<_> = copies.filter_map(|line| line.split(" = ").nth(1)).collect();
        contents.sort_unstable();
        assert_eq!(contents, ["from a", "from b"], "{tree:?}");
    }

    #[gpui::test]
    fn escape_goes_back_to_the_folder(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let names: Vec<_> = (0..500).map(|ix| format!("x{ix:03}")).collect();
        let mut names: Vec<_> = names.iter().map(String::as_str).collect();
        names.push("sub\\");
        test.source.set(r"C:\a", Answer::names(&names));
        test.source.set(r"C:\a\sub", Answer::names(&["y1", "y2"]));
        test.go(r"C:\a");
        test.keys("end up up");
        let before = test.shown();
        let top = |test: &mut Test| {
            test.workspace.read_with(test.cx, |workspace, cx| {
                workspace.active_view().read(cx).first_row_for_tests()
            })
        };
        let first = top(&mut test);
        assert!(first > 100, "{first}");

        test.search("y");
        test.keys("home");
        assert_eq!(test.shown(), ["[y1]", "y2"]);
        assert_eq!(top(&mut test), 0);
        test.keys("escape");
        assert_eq!(test.shown(), before);
        assert_eq!(test.chosen(), ["x497"]);
        assert_eq!(top(&mut test), first);

        // Alt+Left leads there as well.
        test.search("y");
        test.keys("home");
        test.keys("alt-left");
        assert_eq!(test.shown(), before);
        assert_eq!(top(&mut test), first);
    }

    #[gpui::test]
    fn results_have_a_filter_of_their_own(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let filter = |test: &mut Test| {
            test.workspace.read_with(test.cx, |workspace, cx| {
                let view = workspace.active_view().read(cx);
                view.filter.read(cx).text().to_string()
            })
        };
        test.keys("ctrl-f");
        test.cx.simulate_input("note");
        test.keys("enter");
        test.search("1");
        assert_eq!(test.shown(), ["a1", "b1", "c1"]);
        assert_eq!(filter(&mut test), "");
        test.keys("ctrl-f");
        test.cx.simulate_input("b");
        test.keys("enter");
        assert_eq!(test.shown(), ["[b1]"]);
        test.keys("escape");
        assert_eq!(test.shown(), ["[note]"]);
        assert_eq!(filter(&mut test), "note");
    }

    #[gpui::test]
    fn a_result_leads_to_its_folder(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.search("a2");
        test.keys("home ctrl-shift-enter");
        assert_eq!(test.tabs(), ["[a]"]);
        assert_eq!(test.shown(), ["a1", "[a2]"]);
        // From a found folder on, one goes back to where the search began.
        test.keys("alt-left");
        assert_eq!(test.tabs(), ["[Windows (C:)]"]);
        test.search("b");
        test.keys("home enter");
        assert_eq!(test.tabs(), ["[b]"]);
        assert_eq!(test.shown(), ["b1"]);
    }

    #[gpui::test]
    fn a_result_is_renamed_in_its_own_folder(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.search("a2");
        test.keys("home f2");
        test.cx.simulate_input("new");
        test.keys("enter");
        test.idle();
        let tree = test.disk.tree().join("\n");
        assert!(tree.contains(r"C:\a\new"), "{tree}");
    }

    #[gpui::test]
    fn a_renamed_result_is_not_mistaken_for_another(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"C:\a", Answer::names(&["report"]));
        test.source.set(r"C:\b", Answer::names(&["report old"]));
        test.disk.file(r"C:\a\report", "first");
        test.disk.file(r"C:\b\report old", "second");
        test.search("report");
        assert_eq!(test.shown(), ["report", "report old"]);
        test.source.set(r"C:\b", Answer::names(&["report"]));
        test.keys("end f2 ctrl-a");
        test.cx.simulate_input("report");
        test.keys("enter");
        test.idle();
        test.until("the renamed file", |workspace, cx| {
            browser(workspace, cx).chosen() == [PathBuf::from(r"C:\b\report")]
        });
    }

    #[gpui::test]
    fn results_of_the_same_name_keep_their_place(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let folders: Vec<_> = (100..400).map(|ix| format!("{ix}\\")).collect();
        let names: Vec<_> = folders.iter().map(String::as_str).collect();
        test.source.set(r"C:\", Answer::names(&names));
        for folder in &folders {
            let folder = format!(r"C:\{}", folder.trim_end_matches('\\'));
            test.source.set(folder, Answer::names(&["index"]));
        }
        test.search("index");
        assert_eq!(test.shown().len(), 300);
        test.keys("home end");
        let first = |test: &mut Test<'_>| {
            test.workspace.read_with(test.cx, |workspace, cx| {
                workspace.active_view().read(cx).first_row_for_tests()
            })
        };
        let before = first(&mut test);
        assert!(before > 100, "{before}");
        // One more, to see that the new results are there.
        test.source
            .set(r"C:\100", Answer::names(&["index", "index 2"]));
        test.workspace
            .update(test.cx, |workspace, cx| workspace.search_again(cx));
        test.until("the new results", |workspace, cx| {
            browser(workspace, cx).len() == 301
        });
        assert_eq!(first(&mut test), before);
    }

    #[gpui::test]
    fn nothing_new_goes_into_results(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.clipboard
            .put(&[r"C:\note".into()], Intent::Copy)
            .unwrap();
        test.search("a1");
        for key in ["ctrl-v", "ctrl-shift-n"] {
            test.keys(key);
            test.idle();
            assert_eq!(test.notice(), Some(Notice::InResults), "{key}");
            assert_eq!(test.name_field(), None, "{key}");
        }
        assert_eq!(test.jobs(), [""; 0]);

        test.source.set_drives(Answer::names(&["C:", "D:"]));
        test.keys("escape alt-up ctrl-shift-f");
        assert_eq!(test.notice(), Some(Notice::NoSearchHere));
    }

    #[gpui::test]
    fn keys_in_the_search_field_do_not_touch_files(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("ctrl-a");
        test.type_search("a1");
        test.wait(400);
        assert_eq!(test.shown(), ["a1"]);
        test.keys("home shift-end delete f2 shift-delete ctrl-a delete ctrl-x ctrl-shift-x");
        test.idle();
        assert_eq!(test.jobs(), [""; 0]);
        assert_eq!(test.name_field(), None);
        assert_eq!(test.question(), None);
        assert_eq!(test.clipboard.clip(), None);
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n and more";

    #[gpui::test]
    fn space_opens_and_closes(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.previews.set(r"C:\note", "one\ntwo");
        // At first the keyboard is at nothing.
        test.keys("space");
        assert_eq!(test.preview(), None);
        test.keys("end space");
        test.wait_for_preview("note", "one|two");
        test.keys("space");
        assert_eq!(test.preview(), None);
        test.keys("space");
        test.wait_for_preview("note", "one|two");
        test.keys("escape");
        assert_eq!(test.preview(), None);
        // The list has the keyboard all the time.
        test.keys("up");
        assert_eq!(test.shown(), ["a", "b", "[c]", "note"]);
    }

    #[gpui::test]
    fn holding_space_does_not_flicker(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.previews.set(r"C:\note", "text");
        test.keys("end space");
        for _ in 0..3 {
            test.cx.simulate_event(KeyDownEvent {
                keystroke: Keystroke::parse("space").unwrap(),
                is_held: true,
                prefer_character_input: false,
            });
        }
        test.wait_for_preview("note", "text");
    }

    #[gpui::test]
    fn space_between_letters_is_a_letter(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let names = Answer::names(&["bao", "bao bi", "bao cao"]);
        test.source.set(r"C:\a", names);
        test.go(r"C:\a");
        for key in "b a o space c a o".split(' ') {
            test.keys(key);
        }
        assert_eq!(test.shown(), ["bao", "bao bi", "[bao cao]"]);
        assert_eq!(test.preview(), None);
        test.cx.executor().advance_clock(Duration::from_secs(2));
        test.keys("space");
        assert_eq!(test.preview().unwrap().0, "bao cao");
    }

    #[gpui::test]
    fn the_preview_follows_the_list(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source
            .set(r"C:\a", Answer::names(&["1", "2", "3", "4\\"]));
        test.source.set(r"C:\a\4", Answer::names(&["x"]));
        test.previews.set(r"C:\a\1", "first");
        test.previews.set(r"C:\a\2", PNG);
        test.previews.set(r"C:\a\3", b"\0\x01");
        test.go(r"C:\a");
        test.keys("home space");
        // Folders come first, and have nothing to read.
        test.wait_for_preview("4", "None");
        test.keys("down");
        test.wait_for_preview("1", "first");
        test.keys("down");
        test.wait_for_preview("2", "400 × 300");
        test.keys("down");
        test.wait_for_preview("3", "Some(NotSupported)");
        test.keys("up up");
        test.wait_for_preview("1", "first");
        // In another folder it is over.
        test.keys("up enter");
        assert_eq!(test.preview(), None);
    }

    #[gpui::test]
    fn a_document_shows_its_first_page(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.previews.set(r"C:\note", b"%PDF-1.7\n and more");
        test.keys("end");
        test.wait_beside("note", "Trang 1 trong 3");
        test.keys("space");
        test.wait_for_preview("note", "Trang 1 trong 3");
    }

    #[gpui::test]
    fn holding_an_arrow_shows_only_the_last_file(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        // Beside the list there is no other one that reads.
        test.keys("alt-p");
        let names: Vec<_> = (100..=200).map(|ix| ix.to_string()).collect();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        test.source.set(r"C:\a", Answer::names(&names));
        let gate = Gate::default();
        let first = r"C:\a\100";
        test.previews.set_behind(first, "first", &gate);
        test.previews.set(r"C:\a\200", "last");
        test.go(r"C:\a");
        test.keys("home space");
        let previews = Arc::clone(&test.previews);
        test.until("the first read", |_, _| !previews.reads().is_empty());
        test.cx.simulate_keystrokes(&["down"; 100].join(" "));
        gate.allow(1);
        test.wait_for_preview("200", "last");
        assert!(previews.reads().len() <= 2, "{:?}", previews.reads());
    }

    #[gpui::test]
    fn online_files_show_only_facts(cx: &mut TestAppContext) {
        const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
        const REPARSE_POINT: u32 = 0x400;
        const SYMLINK: u32 = 0xA000_000C;
        let mut test = Test::new(cx);
        let mut table = EntryTable::default();
        for (name, attributes, reparse_tag) in [
            ("link", REPARSE_POINT, SYMLINK),
            ("online", RECALL_ON_DATA_ACCESS, 0),
        ] {
            let name: Vec<u16> = name.encode_utf16().collect();
            let entry = RawEntry {
                name: &name,
                size: 5000,
                modified: 0,
                attributes,
                reparse_tag,
                drive: None,
            };
            table.push(entry).unwrap();
        }
        test.source
            .set(r"C:\a", Answer::default().then_table(table));
        test.go(r"C:\a");
        test.keys("end space");
        test.wait_for_preview("online", "Some(OnlineOnly)");
        test.keys("up");
        test.wait_for_preview("link", "None");
        assert!(test.previews.reads().is_empty());
    }

    #[gpui::test]
    fn the_file_can_change_under_the_preview(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        // Beside the list there is no other one that reads.
        test.keys("alt-p");
        test.source.set(r"C:\a", Answer::names(&["1", "2", "3"]));
        test.previews.set(r"C:\a\2", "before");
        test.previews.set(r"C:\a\3", "other");
        test.go(r"C:\a");
        test.keys("home down space");
        test.wait_for_preview("2", "before");
        let change = |test: &mut Test<'_>, names: &[&str]| {
            test.source.set(r"C:\a", Answer::names(names));
            let watch = Arc::clone(&test.watch);
            test.until("the watch", |_, _| {
                watch.running().contains(&PathBuf::from(r"C:\a"))
            });
            test.watch.report(r"C:\a", Change::Changed);
            let len = names.len();
            let start = Instant::now();
            loop {
                test.cx.executor().advance_clock(Duration::from_secs(1));
                test.cx.run_until_parked();
                if test.shown().len() == len {
                    return;
                }
                assert!(start.elapsed() < Duration::from_secs(10), "no refresh");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        change(&mut test, &["1", "3"]);
        test.wait_for_preview("2", "Some(NotFound)");
        // An arrow goes on from there.
        test.keys("down");
        test.wait_for_preview("3", "other");
        change(&mut test, &["0", "1", "3"]);
        test.wait_for_preview("3", "other");
        assert_eq!(test.previews.reads().len(), 2);
    }

    #[gpui::test]
    fn a_preview_ends_when_the_keyboard_goes_elsewhere(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        // Windows in tests are in the background, where nothing has the keyboard.
        test.cx.update(|window, _| window.activate_window());
        test.previews.set(r"C:\note", "text");
        for keys in ["ctrl-f", "ctrl-l", "ctrl-t", "f6", "ctrl-shift-f"] {
            // Two panes, so that there is another one to go to.
            if keys == "f6" {
                test.keys("ctrl-\\");
            }
            test.go(r"C:\");
            test.keys("end space");
            test.wait_for_preview("note", "text");
            test.keys(keys);
            assert_eq!(test.preview(), None, "{keys}");
        }
    }

    #[gpui::test]
    fn a_long_text_scrolls_by_pages(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.previews.set(r"C:\note", "line\n".repeat(1000));
        test.keys("end space");
        test.until("a text", |workspace, cx| {
            let preview = workspace.preview.as_ref().unwrap().read(cx);
            matches!(preview.content, Content::Text(_))
        });
        let top = |test: &mut Test<'_>| {
            test.workspace.read_with(test.cx, |workspace, cx| {
                let preview = workspace.preview.as_ref().unwrap().read(cx);
                preview.top()
            })
        };
        test.keys("pagedown");
        let page = top(&mut test);
        assert!((5..100).contains(&page), "{page}");
        test.keys("pagedown");
        assert_eq!(top(&mut test), 2 * page);
        test.keys("pageup pageup pageup");
        assert_eq!(top(&mut test), 0);
        // The list stayed where it was.
        assert_eq!(test.shown(), ["a", "b", "c", "[note]"]);
    }

    impl Test<'_> {
        fn bounds(&mut self, what: &'static str) -> Bounds<gpui::Pixels> {
            self.cx.run_until_parked();
            let bounds = self.cx.debug_bounds(what);
            bounds.unwrap_or_else(|| panic!("no {what}"))
        }

        fn is_shown(&mut self, what: &'static str) -> bool {
            self.cx.run_until_parked();
            self.cx.debug_bounds(what).is_some()
        }

        fn click(&mut self, what: &'static str) {
            let at = self.bounds(what).center();
            self.cx.simulate_click(at, Modifiers::default());
            self.ready();
        }

        fn press_middle(&mut self, what: &'static str) {
            let at = self.bounds(what).center();
            self.cx
                .simulate_mouse_down(at, MouseButton::Middle, Modifiers::default());
            self.ready();
        }

        fn drag(&mut self, from: gpui::Point<gpui::Pixels>, to: gpui::Point<gpui::Pixels>) {
            let (left, none) = (MouseButton::Left, Modifiers::default());
            self.cx.simulate_mouse_down(from, left, none);
            self.cx.simulate_mouse_move(to, left, none);
            self.cx.simulate_mouse_up(to, left, none);
            self.cx.run_until_parked();
        }

        fn resize(&mut self, width: f32, height: f32) {
            self.cx.simulate_resize(size(px(width), px(height)));
            self.cx.run_until_parked();
        }

        fn place(&mut self) -> Location {
            self.workspace.read_with(self.cx, |workspace, cx| {
                browser(workspace, cx).location().clone()
            })
        }
    }

    #[gpui::test]
    fn the_tabs_leave_room_to_move_the_window(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.resize(640.0, 400.0);
        test.keys("ctrl-t ctrl-t ctrl-t ctrl-t ctrl-t ctrl-t ctrl-t");
        for split in [false, true] {
            if split {
                test.keys("ctrl-\\");
                assert!(test.bounds("grip 1").size.width >= px(GRIP_WIDTH));
                assert!(!test.bounds("grip 1").intersects(&test.bounds("tab 1 0")));
            }
            let grip = test.bounds("grip 0");
            assert!(grip.size.width >= px(GRIP_WIDTH));
            // Windows moves the window there, so no click would arrive.
            for button in ["tab 0 0", "tab 0 7", "new tab 0"] {
                assert!(!grip.intersects(&test.bounds(button)), "{button}");
            }
            let close = test.bounds(text::CLOSE_WINDOW);
            assert_eq!((close.right(), close.top()), (px(640.0), px(0.0)));
            let last = test.bounds(if split { "grip 1" } else { "grip 0" });
            assert!(last.right() <= test.bounds(text::MINIMIZE).left());
        }
    }

    #[gpui::test]
    fn a_click_chooses_a_tab(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.keys("ctrl-t");
        test.go(r"C:\a");
        test.click("tab 0 0");
        assert_eq!(test.tabs(), ["[Windows (C:)] a"]);
        test.click("tab 0 1");
        assert_eq!(test.tabs(), ["Windows (C:) [a]"]);
        test.click("new tab 0");
        assert_eq!(test.tabs(), ["Windows (C:) a [a]"]);
    }

    #[gpui::test]
    fn a_question_keeps_the_tabs_out_of_reach(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("ctrl-t home shift-delete");
        test.asked();
        let at = test.bounds("tab 0 0").center();
        test.cx.simulate_click(at, Modifiers::default());
        assert_eq!(test.tabs(), ["a [a]"]);
        // The window can still be moved and closed.
        assert!(test.bounds("grip of question").contains(&at));
        assert!(test.is_shown(text::CLOSE_WINDOW));
    }

    #[gpui::test]
    fn a_click_goes_to_a_place(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"D:\", Answer::names(&["d1"]));
        test.source.set_drives(Answer::names(&["C: Windows"]));
        test.keys("ctrl-f");
        test.click("place Data (D:)");
        assert_eq!(test.place(), folder(r"D:\"));
        // The keyboard is in the list, not in the field where it was.
        test.keys("home");
        assert_eq!(test.shown(), ["[d1]"]);
        test.press_middle("place Windows (C:)");
        assert_eq!(test.tabs(), ["Data (D:) [Windows (C:)]"]);
        test.click("head PC này");
        assert_eq!(test.place(), Location::Drives);
    }

    #[gpui::test]
    fn a_place_opens_in_the_active_pane(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"D:\", Answer::names(&["d1"]));
        test.keys("ctrl-\\");
        assert_eq!(test.active_pane(), 1);
        test.click("place Data (D:)");
        assert_eq!(test.tabs(), ["[Windows (C:)]", "[Data (D:)]"]);
        test.keys("f6");
        test.click("place Data (D:)");
        assert_eq!(test.tabs(), ["[Data (D:)]", "[Data (D:)]"]);
    }

    /// As with a pinned folder on a server that is off.
    #[gpui::test]
    fn a_dead_place_holds_up_nothing(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let gate = Gate::default();
        let names = Answer::names(&["never"]);
        test.source.set(r"D:\", names.behind(&gate));
        let at = test.bounds("place Data (D:)").center();
        test.cx.simulate_click(at, Modifiers::default());
        test.cx.run_until_parked();
        assert_eq!(test.place(), folder(r"D:\"));
        test.click("place Windows (C:)");
        assert_eq!(test.shown().len(), 4);
        gate.allow(1);
        test.ready();
        assert_eq!(test.shown().len(), 4);
    }

    #[gpui::test]
    fn a_group_folds(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.click("arrow PC này");
        assert!(!test.is_shown("place Data (D:)"));
        // Only that: the list stays where it was.
        assert_eq!(test.place(), folder(r"C:\"));
        test.click("arrow PC này");
        assert!(test.is_shown("place Data (D:)"));
    }

    #[gpui::test]
    fn the_name_of_a_server_can_be_typed(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"\\nas\docs\", Answer::names(&["report"]));
        test.click("head Mạng");
        test.cx.simulate_input(r"nas\docs");
        test.keys("enter");
        assert_eq!(test.place(), folder(r"\\nas\docs\"));
        assert_eq!(test.shown(), ["report"]);
    }

    #[gpui::test]
    fn places_go_when_there_is_no_room_or_no_wish(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        assert!(test.is_shown("places"));
        test.resize(700.0, 500.0);
        assert!(!test.is_shown("places"));
        test.resize(1000.0, 500.0);
        assert!(test.is_shown("places"));
        test.cx.dispatch_action(ToggleSidebar);
        assert!(!test.is_shown("places"));
        test.cx.dispatch_action(ToggleSidebar);
        assert!(test.is_shown("places"));
    }

    #[gpui::test]
    fn coming_back_reads_the_places_again(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.places
            .set(PlaceGroup::Drives, &[("Windows (C:)", r"C:\")]);
        test.cx.deactivate_window();
        test.cx.run_until_parked();
        assert!(test.is_shown("place Data (D:)"));
        test.cx.update(|window, _| window.activate_window());
        test.until("the drive to go", |workspace, cx| {
            workspace.places.read(cx).group(PlaceGroup::Drives).count() == 1
        });
        assert!(!test.is_shown("place Data (D:)"));
    }

    impl Test<'_> {
        fn right_click(&mut self, what: &'static str) {
            let at = self.bounds(what).center();
            self.right_click_at(at);
        }

        fn right_click_at(&mut self, at: gpui::Point<gpui::Pixels>) {
            self.cx
                .simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
            self.cx
                .simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
            self.cx.run_until_parked();
        }

        fn recycled(&self) -> Vec<String> {
            let paths = self.disk.recycled();
            paths.iter().map(|path| text::name(path)).collect()
        }

        /// The names of the files that are really in a folder.
        fn files(&self, folder: &str) -> Vec<String> {
            let tree = self.disk.tree();
            let below = format!(r"{folder}\");
            let names = tree.iter().filter_map(|line| line.strip_prefix(&below));
            let name = |line: &str| line.split([' ', '=']).next().unwrap_or(line).to_owned();
            names.map(name).collect()
        }

        /// The entry of the open menu that Enter would choose.
        fn lit(&mut self) -> String {
            self.workspace.read_with(self.cx, |workspace, cx| {
                let menu = workspace.active_view().read(cx).menu().unwrap();
                menu.read(cx).lit().unwrap().to_string()
            })
        }

        /// What other programs were given so far: the tool and the paths.
        fn tool_runs(&mut self) -> Vec<(Tool, Vec<String>)> {
            self.cx.run_until_parked();
            let text = |path: PathBuf| path.display().to_string();
            let runs = self.tools.runs().into_iter();
            runs.map(|(tool, items)| (tool, items.into_iter().map(text).collect()))
                .collect()
        }

        /// The entries of the open menu that can be chosen, and `-` before the others.
        fn menu(&mut self) -> Vec<String> {
            self.workspace.read_with(self.cx, |workspace, cx| {
                let Some(menu) = workspace.active_view().read(cx).menu() else {
                    return Vec::new();
                };
                let entries = menu.read(cx).entries().iter();
                let label = |entry: &Entry| match entry {
                    Entry::Line => None,
                    Entry::Item {
                        label,
                        is_enabled: true,
                        ..
                    } => Some(label.to_string()),
                    Entry::Item { label, .. } => Some(format!("-{label}")),
                };
                entries.filter_map(label).collect()
            })
        }
    }

    #[gpui::test]
    fn every_command_is_what_its_key_does(cx: &mut TestAppContext) {
        use Command::*;
        let test = Test::new(cx);
        for command in [
            NewFolder,
            Cut,
            Copy,
            Paste,
            Rename,
            Recycle,
            Erase,
            Open,
            OpenInTab,
            OpenPlace,
            CopyAcross,
            MoveAcross,
            ChooseAll,
            Refresh,
            FindBelow,
            ToggleHidden,
            ToggleSecondPane,
            TogglePreviewPane,
            Properties,
        ] {
            let action = command.action().unwrap();
            let keys = command.keys().to_lowercase().replace('+', "-");
            let keys: &str = keys.leak();
            let wanted = Keystroke::parse(keys).unwrap();
            let is_bound = test.cx.update(|_, cx| {
                let keymap = cx.key_bindings();
                let keymap = keymap.borrow();
                let mut bindings = keymap.bindings_for_action(&*action);
                bindings.any(|binding| *binding.keystrokes()[0].inner() == wanted)
            });
            assert!(is_bound, "{command:?} and {keys}");
        }
    }

    #[gpui::test]
    fn the_buttons_know_what_is_chosen(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        // Nothing is chosen, so nothing happens and nothing is asked.
        for button in [
            "button Xóa vào Thùng rác",
            "button Đổi tên",
            "button Cắt",
            "button Chép",
        ] {
            test.click(button);
        }
        assert_eq!(test.jobs(), Vec::<String>::new());
        assert_eq!(test.name_field(), None);

        test.keys("home");
        test.click("button Đổi tên");
        assert_eq!(test.name_field().unwrap().1, "a1");
        test.keys("escape");
        test.click("button Thư mục mới");
        assert_eq!(test.name_field().unwrap().1, text::NEW_FOLDER_NAME);
        test.keys("escape");
        test.click("button Xóa vào Thùng rác");
        test.idle();
        assert_eq!(test.recycled(), ["a1"]);
    }

    #[gpui::test]
    fn cut_and_paste_with_the_mouse(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("home");
        test.click("button Cắt");
        test.idle();
        test.go(r"C:\b");
        test.click("button Dán");
        test.idle();
        assert_eq!(test.files(r"C:\b"), ["a1", "b1"]);
        assert_eq!(test.files(r"C:\a"), ["a2"]);
    }

    /// The one mistake that must never happen.
    #[gpui::test]
    fn a_button_deletes_in_its_own_pane(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("ctrl-\\");
        test.go(r"C:\b");
        test.keys("home f6 home");
        assert_eq!(test.active_pane(), 0);
        // Both panes have such a button, and the last one drawn is the one on the right.
        let right = test.bounds("button Xóa vào Thùng rác").center();
        assert!(right.x > px(600.0));
        test.cx.simulate_click(right, Modifiers::default());
        test.idle();
        assert_eq!(test.recycled(), ["b1"]);

        // A screen reader can press it without a mouse coming near the pane.
        test.keys("f6");
        assert_eq!(test.active_pane(), 0);
        let view = test
            .workspace
            .read_with(test.cx, |workspace, _| workspace.panes[1].view().clone());
        test.cx.update(|window, cx| {
            test.workspace.update(cx, |workspace, cx| {
                workspace.act(&view, Command::NewFolder, window, cx);
            });
        });
        test.cx.run_until_parked();
        assert_eq!(test.active_pane(), 1);
        assert!(test.name_field().is_some());
    }

    #[gpui::test]
    fn a_right_click_is_about_the_row_it_hits(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("home");
        test.right_click("row 1");
        assert_eq!(test.shown(), ["a1", "[a2]"]);
        assert_eq!(
            test.menu(),
            [
                "Mở",
                "-Mở trong tab mới",
                "Mở bằng…",
                "Xem trước",
                "Cắt",
                "Chép",
                "Chép đường dẫn",
                "Đổi tên",
                "Xóa vào Thùng rác",
                "Xóa hẳn…",
                "Nén thành file RAR",
                "Nén thành file ZIP",
                "Mở trong Terminal",
                "Thuộc tính",
                "Thêm lựa chọn…",
            ]
        );
        test.click("item Xóa vào Thùng rác");
        test.idle();
        assert_eq!(test.recycled(), ["a2"]);
        assert_eq!(test.menu(), Vec::<String>::new());
    }

    #[gpui::test]
    fn a_right_click_on_one_of_several_is_about_all(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("ctrl-a");
        test.right_click("row 0");
        assert_eq!(test.chosen(), ["a1", "a2"]);
        assert!(test.menu().contains(&"-Đổi tên".to_owned()));
        // Erasing asks here just as it does with the key.
        test.click("item Xóa hẳn…");
        test.asked();
        assert_eq!(test.files(r"C:\a"), ["a1", "a2"]);
        test.press("escape");
        test.idle();
    }

    #[gpui::test]
    fn a_right_click_beside_the_rows_is_about_the_folder(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("home");
        let below = test.bounds("row 1").center() + point(px(0.0), px(100.0));
        test.right_click_at(below);
        assert_eq!(test.chosen(), Vec::<String>::new());
        assert_eq!(test.menu()[..2], ["Thư mục mới", "Dán"]);
        test.press("escape");
        assert_eq!(test.menu(), Vec::<String>::new());
        // The keyboard is back in the list.
        test.keys("home");
        assert_eq!(test.shown(), ["[a1]", "a2"]);
    }

    #[gpui::test]
    fn a_menu_goes_when_its_file_goes(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.right_click("row 0");
        let delete = test.bounds("item Xóa vào Thùng rác").center();
        test.source.set(r"C:\a", Answer::names(&["a2", "a3"]));
        test.watch.report(r"C:\a", Change::Changed);
        test.until("the other list", |workspace, cx| {
            shown(browser(workspace, cx))[0].contains("a2")
        });
        assert_eq!(test.menu(), Vec::<String>::new());
        test.cx.simulate_click(delete, Modifiers::default());
        test.idle();
        assert_eq!(test.jobs(), Vec::<String>::new());
    }

    #[gpui::test]
    fn a_menu_stays_while_its_file_does(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.right_click("row 1");
        test.source.set(r"C:\a", Answer::names(&["a0", "a1", "a2"]));
        test.watch.report(r"C:\a", Change::Changed);
        test.until("the other list", |workspace, cx| {
            browser(workspace, cx).len() == 3
        });
        test.click("item Xóa vào Thùng rác");
        test.idle();
        assert_eq!(test.recycled(), ["a2"]);
    }

    #[gpui::test]
    fn other_programs_get_what_is_chosen(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source
            .set(r"C:\a", Answer::names(&["d\\", "x.zip", "y"]));
        test.go(r"C:\a");
        let mut expected = Vec::new();
        for (row, item, tool, items) in [
            (0, "Mở trong Terminal", Tool::Terminal, r"C:\a\d"),
            (1, "Mở bằng…", Tool::OpenWith, r"C:\a\x.zip"),
            (1, "Mở trong Terminal", Tool::Terminal, r"C:\a"),
            (
                1,
                "Giải nén tại đây",
                Tool::Unpack(UnpackTo::Here),
                r"C:\a\x.zip",
            ),
            (
                1,
                "Giải nén vào thư mục riêng",
                Tool::Unpack(UnpackTo::OwnFolder),
                r"C:\a\x.zip",
            ),
            (
                2,
                "Nén thành file RAR",
                Tool::Pack(ArchiveKind::Rar),
                r"C:\a\y",
            ),
            (2, "Thêm lựa chọn…", Tool::MoreOptions, r"C:\a\y"),
        ] {
            test.keys("home");
            test.right_click(format!("row {row}").leak());
            test.click(format!("item {item}").leak());
            expected.push((tool, vec![items.to_owned()]));
            assert_eq!(test.tool_runs(), expected);
        }

        test.keys("ctrl-a alt-enter");
        let all = [r"C:\a\d", r"C:\a\x.zip", r"C:\a\y"].map(str::to_owned);
        assert_eq!(
            test.tool_runs().pop(),
            Some((Tool::Properties, all.to_vec()))
        );
        test.right_click("row 1");
        // Not for several at once.
        assert!(!test.is_shown("item Mở bằng…"));
        assert!(!test.is_shown("item Giải nén tại đây"));
        test.click("item Nén thành file ZIP");
        assert_eq!(
            test.tool_runs().pop(),
            Some((Tool::Pack(ArchiveKind::Zip), all.to_vec()))
        );
        test.right_click("row 1");
        test.click("item Chép đường dẫn");
        test.cx.run_until_parked();
        let copied = [r#""C:\a\d""#, r#""C:\a\x.zip""#, r#""C:\a\y""#].join("\r\n");
        assert_eq!(test.clipboard.text(), Some(copied.into()));
        assert_eq!(test.notice(), None);
    }

    #[gpui::test]
    fn paths_of_all_that_was_found_are_copied(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"C:\a", Answer::names(&["ab\\"]));
        test.source.set(r"C:\a\ab", Answer::names(&["ab1"]));
        test.go(r"C:\a");
        test.keys("ctrl-shift-f");
        test.cx.simulate_input("ab");
        test.keys("enter");
        test.until("both", |workspace, cx| browser(workspace, cx).len() == 2);
        test.keys("ctrl-a");
        test.right_click("row 0");
        // There is no one folder for the archive.
        assert!(!test.is_shown("item Nén thành file ZIP"));
        test.click("item Chép đường dẫn");
        test.cx.run_until_parked();
        let copied = test.clipboard.text().unwrap().into_string().unwrap();
        let mut lines: Vec<_> = copied.lines().collect();
        lines.sort_unstable();
        assert_eq!(lines, [r#""C:\a\ab""#, r#""C:\a\ab\ab1""#]);

        test.clipboard.set_busy(true);
        test.right_click("row 0");
        test.click("item Chép đường dẫn");
        test.cx.run_until_parked();
        assert_eq!(test.notice(), Some(Notice::Clipboard(ClipError::Busy)));
    }

    #[gpui::test]
    fn a_folder_and_a_drive_have_properties(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        // Nothing is chosen, so it is about the folder.
        test.keys("alt-enter");
        let last = Some((Tool::Properties, vec![r"C:\a".to_owned()]));
        assert_eq!(test.tool_runs().pop(), last);
        test.source.set_drives(Answer::names(&["C:\\", "D:\\"]));
        test.go(r"C:\");
        test.keys("alt-up end alt-enter");
        let last = Some((Tool::Properties, vec![r"D:\".to_owned()]));
        assert_eq!(test.tool_runs().pop(), last);
        test.right_click("row 0");
        assert_eq!(
            test.menu(),
            ["Mở", "Mở trong tab mới", "Mở trong Terminal", "Thuộc tính"]
        );
    }

    #[gpui::test]
    fn a_tool_that_does_not_start_says_why(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.tools.fail(ToolError::NotAnswering);
        test.go(r"C:\a");
        test.keys("home");
        test.right_click("row 0");
        test.click("item Thêm lựa chọn…");
        test.cx.run_until_parked();
        let notice = Notice::CannotUse {
            tool: Tool::MoreOptions,
            error: ToolError::NotAnswering,
        };
        assert_eq!(test.notice(), Some(notice));
    }

    #[gpui::test]
    fn the_keyboard_works_a_menu(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.keys("end shift-f10");
        assert_eq!(test.menu()[0], "Mở");
        // Up from the first one is the last one.
        test.press("up");
        while test.lit() != "Đổi tên" {
            test.press("up");
        }
        test.press("enter");
        assert_eq!(test.name_field().unwrap().1, "a2");
        test.keys("escape");
        // A letter in a menu is no letter for the list below it.
        test.keys("home menu");
        test.cx.simulate_input("a2");
        test.press("escape");
        assert_eq!(test.shown(), ["[a1]", "a2"]);
        // Another tab has no use for this menu.
        test.keys("menu ctrl-t");
        assert_eq!(test.tabs(), ["a [a]"]);
        test.keys("ctrl-tab");
        assert_eq!(test.menu(), Vec::<String>::new());
    }

    #[gpui::test]
    fn the_sort_menu_sorts(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        test.click("button Sắp xếp");
        test.click("item Giảm dần");
        assert_eq!(test.shown(), ["a2", "a1"]);
        test.click("button Sắp xếp");
        test.click("item Giảm dần");
        assert_eq!(test.shown(), ["a2", "a1"]);
        // A second click on the button closes its menu.
        test.click("button Sắp xếp");
        assert!(test.is_shown("menu"));
        test.click("button Sắp xếp");
        assert!(!test.is_shown("menu"));
        test.click("button Xem");
        test.click("item Hai khung cạnh nhau");
        assert_eq!(test.tabs(), ["[a]", "[a]"]);
    }

    #[gpui::test]
    fn a_menu_fits_into_a_small_window(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.resize(640.0, 320.0);
        test.keys("ctrl-\\");
        test.click("button Lệnh khác");
        let menu = test.bounds("menu");
        assert!(menu.top() >= px(0.0) && menu.bottom() <= px(320.0));
        assert!(menu.left() >= px(0.0) && menu.right() <= px(640.0));
        // All other menus are in this one, and the keyboard reaches the end of it.
        test.press("end");
        assert!(test.bounds("item Khung xem trước").bottom() <= menu.bottom());
        test.press("enter");
        assert!(
            !test
                .workspace
                .read_with(test.cx, |this, _| this.wants_preview)
        );
    }

    #[gpui::test]
    fn each_part_of_the_address_leads_there(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"C:\a\Ảnh cưới", Answer::names(&["1.jpg"]));
        test.go(r"C:\a\Ảnh cưới");
        assert!(test.is_shown("part Ảnh cưới"));
        test.click("part a");
        assert_eq!(test.place(), folder(r"C:\a"));
        test.keys("home");
        assert_eq!(test.shown(), ["[a1]", "a2"]);
        test.click("part Windows (C:)");
        assert_eq!(test.place(), folder(r"C:\"));

        test.source
            .set(r"\\wsl.localhost\Ubuntu\home", Answer::names(&["me\\"]));
        test.source
            .set(r"\\wsl.localhost\Ubuntu\", Answer::names(&["home\\"]));
        test.go(r"\\wsl.localhost\Ubuntu\home");
        test.click("part Ubuntu");
        assert_eq!(test.place(), folder(r"\\wsl.localhost\Ubuntu\"));
        test.source.set(r"\\nas\docs\x", Answer::names(&[]));
        test.source.set(r"\\nas\docs\", Answer::names(&["x\\"]));
        test.go(r"\\nas\docs\x");
        test.click(r"part docs (\\nas)");
        assert_eq!(test.place(), folder(r"\\nas\docs\"));
    }

    #[gpui::test]
    fn two_narrow_panes_show_where_they_are_and_every_button(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source
            .set(r"C:\a\folder of mine", Answer::names(&["x"]));
        test.go(r"C:\a\folder of mine");
        test.keys("ctrl-\\");
        for width in [640.0, 830.0] {
            test.resize(width, 500.0);
            // The second pane, drawn last, is the one found, and ends with the window.
            let more = test.bounds("button Lệnh khác");
            assert!(more.right() <= px(width), "{width}: {more:?}");
            let last = test.bounds("part folder of mine");
            assert!(last.size.width >= px(60.0), "{width}: {last:?}");
            assert!(last.right() <= test.bounds("parts").right(), "{width}");
        }
    }

    /// The list has the keyboard, so letting go of the space bar counts as a click on it.
    #[gpui::test]
    fn a_preview_keeps_what_is_chosen(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.keys("ctrl-a");
        let chosen = test.chosen();
        assert!(!chosen.is_empty());
        test.press("space");
        assert_eq!(test.chosen(), chosen);
    }

    #[gpui::test]
    fn the_preview_beside_follows_what_is_chosen(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source
            .set(r"C:\a", Answer::names(&["1", "2", "3", "4\\"]));
        test.previews.set(r"C:\a\1", "first");
        test.previews.set(r"C:\a\2", PNG);
        test.previews.set(r"C:\a\3", b"\0\x01");
        test.previews.set(r"C:\note", "note");
        assert!(test.is_shown("preview pane"));
        assert_eq!(test.beside(), None);
        test.keys("end");
        test.wait_beside("note", "note");
        // In another folder nothing is chosen at first, and the pane stays.
        test.go(r"C:\a");
        assert_eq!(test.beside(), None);
        assert!(test.is_shown("preview pane"));
        test.keys("home");
        test.wait_beside("4", "None");
        test.keys("down");
        test.wait_beside("1", "first");
        test.click("row 2");
        test.wait_beside("2", "400 × 300");
        test.keys("down");
        test.wait_beside("3", "Some(NotSupported)");
        // More than one is no file to show.
        test.keys("shift-up");
        assert_eq!(test.beside(), None);
        test.keys("up");
        test.wait_beside("1", "first");
        // The other keys mean the list, as without the pane.
        test.keys("escape");
        assert!(test.is_shown("preview pane"));
        assert_eq!(test.preview(), None);
    }

    #[gpui::test]
    fn the_preview_beside_stays_with_the_keyboard_elsewhere(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.cx.update(|window, _| window.activate_window());
        test.previews.set(r"C:\note", "text");
        test.keys("end");
        test.wait_beside("note", "text");
        test.keys("ctrl-l");
        test.wait_beside("note", "text");
        test.keys("escape");
        // On top of the list it can be seen larger, and leaves the pane alone.
        test.keys("space");
        test.wait_for_preview("note", "text");
        test.keys("escape");
        assert_eq!(test.preview(), None);
        test.wait_beside("note", "text");
    }

    #[gpui::test]
    fn the_preview_beside_is_about_the_active_list(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.resize(1400.0, 700.0);
        test.previews.set(r"C:\note", "text");
        test.previews.set(r"C:\a\a1", "in a");
        test.keys("end");
        test.wait_beside("note", "text");
        test.keys("ctrl-t");
        assert_eq!(test.beside(), None);
        test.go(r"C:\a");
        test.keys("home");
        test.wait_beside("a1", "in a");
        test.keys("ctrl-shift-tab");
        test.wait_beside("note", "text");
        test.keys("ctrl-\\");
        assert_eq!(test.beside(), None);
        test.keys("f6");
        test.wait_beside("note", "text");
    }

    #[gpui::test]
    fn the_preview_beside_goes_when_not_wanted_or_without_room(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.previews.set(r"C:\note", "text");
        test.keys("alt-p");
        assert!(!test.is_shown("preview pane"));
        test.keys("end");
        test.cx.executor().advance_clock(Duration::from_secs(1));
        test.cx.run_until_parked();
        // Out of sight nothing is read.
        assert!(test.previews.reads().is_empty());
        test.click("button Khung xem trước");
        test.wait_beside("note", "text");
        // The list still has the keyboard.
        test.keys("up");
        assert_eq!(test.shown(), ["a", "b", "[c]", "note"]);

        test.resize(640.0, 500.0);
        assert!(test.is_shown("preview pane"));
        test.keys("ctrl-\\");
        assert!(!test.is_shown("preview pane"));
        assert_eq!(test.beside(), None);
        test.resize(1400.0, 500.0);
        assert!(test.is_shown("preview pane"));
        test.click("close preview pane");
        assert!(!test.is_shown("preview pane"));
    }

    impl Test<'_> {
        /// The movie beside the lists: where it is, and whether it plays.
        fn film(&mut self) -> (Duration, bool) {
            self.workspace.read_with(self.cx, |workspace, cx| {
                let beside = workspace.beside.as_ref().unwrap().read(cx);
                let Content::Movie(film) = &beside.content else {
                    panic!("no movie");
                };
                film.read(cx).now()
            })
        }

        /// Draws the pictures of the screen until something is so.
        fn play_until(&mut self, what: &str, condition: impl Fn(&mut Self) -> bool) {
            let start = Instant::now();
            while !condition(self) {
                assert!(start.elapsed() < Duration::from_secs(10), "{what}");
                self.cx.update(|window, cx| window.simulate_next_frame(cx));
                self.cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[gpui::test]
    fn a_movie_plays_only_when_asked(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.previews
            .set_movie(r"C:\note", Duration::from_secs(100));
        test.keys("end");
        test.wait_beside("note", "movie 1:40");
        assert_eq!(test.film(), (Duration::ZERO, false));
        assert_eq!(test.previews.open_movies(), 0);
        assert_eq!(test.sounds.playing(), 0);

        test.click("play movie");
        test.play_until("it plays", |test| {
            test.film().0 > Duration::from_millis(100)
        });
        assert!(test.film().1);
        test.play_until("sound", |test| test.sounds.loud() > 0);
        // The keyboard is still at the list, and the choice too.
        assert_eq!(test.shown().last().unwrap(), "[note]");
        test.click("play movie");
        test.play_until("it rests", |test| test.sounds.playing() == 0);
        let (at, plays) = test.film();
        assert!(!plays);

        // Another place, with one press.
        let line = test.bounds("movie line");
        test.drag(line.center(), line.center());
        test.play_until("the middle", |test| {
            let at = test.film().0.as_secs();
            (49..=51).contains(&at)
        });
        assert!(at < Duration::from_secs(49) && !test.film().1);

        // The picture is a button too, and another file ends it all.
        test.click("movie");
        test.play_until("it plays on", |test| test.sounds.playing() == 1);
        test.keys("home");
        test.play_until("the end", |test| {
            test.previews.open_movies() == 0 && test.sounds.playing() == 0
        });
    }

    #[gpui::test]
    fn the_mouse_can_hold_a_movie(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.previews
            .set_movie(r"C:\note", Duration::from_secs(100));
        test.keys("end");
        test.wait_beside("note", "movie 1:40");
        test.click("play movie");
        test.play_until("it plays", |test| test.sounds.playing() == 1);
        let line = test.bounds("movie line");
        let at = |part: f32| point(line.left() + line.size.width * part, line.center().y);
        let none = gpui::Modifiers::default();
        test.cx
            .simulate_mouse_down(at(0.2), MouseButton::Left, none);
        // Far more places than there is time for, up to the very end and beyond.
        for part in 2..15 {
            let to = at(part as f32 / 10.0);
            test.cx.simulate_mouse_move(to, MouseButton::Left, none);
        }
        test.play_until("the end", |test| test.film().0 == Duration::from_secs(100));
        for _ in 0..5 {
            test.cx.update(|window, cx| window.simulate_next_frame(cx));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(test.film(), (Duration::from_secs(100), false));
        test.cx
            .simulate_mouse_move(at(0.5), MouseButton::Left, none);
        test.cx.simulate_mouse_up(at(0.5), MouseButton::Left, none);
        test.play_until("it plays on in the middle", |test| {
            let (at, plays) = test.film();
            plays && at > Duration::from_secs(49) && test.sounds.playing() == 1
        });
    }

    #[gpui::test]
    fn a_movie_plays_on_when_there_is_other_room(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.previews
            .set_movie(r"C:\note", Duration::from_secs(100));
        test.keys("end");
        test.wait_beside("note", "movie 1:40");
        // Asks for a larger picture, which is still to come when the button is pressed.
        test.resize(1500.0, 700.0);
        test.click("play movie");
        for _ in 0..50 {
            test.cx.executor().advance_clock(Duration::from_millis(10));
            test.cx.update(|window, cx| window.simulate_next_frame(cx));
            test.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(test.film().1);
        test.play_until("it plays", |test| {
            test.film().0 > Duration::from_millis(100)
        });
        assert_eq!(test.previews.open_movies(), 1);
    }

    #[gpui::test]
    fn a_movie_is_closed_at_its_end(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.previews
            .set_movie(r"C:\note", Duration::from_millis(300));
        test.keys("end");
        test.wait_beside("note", "movie 0:00");
        for _ in 0..2 {
            test.click("play movie");
            test.play_until("the end", |test| !test.film().1);
            assert_eq!(test.film().0, Duration::ZERO);
            test.play_until("all is closed", |test| test.previews.open_movies() == 0);
        }
    }

    #[gpui::test]
    fn a_movie_rests_under_another_preview(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.previews
            .set_movie(r"C:\note", Duration::from_secs(100));
        test.keys("end");
        test.wait_beside("note", "movie 1:40");
        test.click("play movie");
        test.play_until("it plays", |test| test.sounds.playing() == 1);
        test.press("space");
        test.wait_for_preview("note", "movie 1:40");
        assert!(!test.film().1);
        test.play_until("no sound", |test| test.sounds.playing() == 0);
        test.press("space");
        assert_eq!(test.preview(), None);
    }

    #[gpui::test]
    fn the_sound_of_all_movies_can_be_off(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        for name in ["note", "a"] {
            test.previews
                .set_movie(format!(r"C:\{name}"), Duration::from_secs(100));
        }
        test.source.set(r"C:\", Answer::names(&["a", "note"]));
        test.keys("f5 end");
        test.wait_beside("note", "movie 1:40");
        test.click("mute movie");
        test.keys("home");
        test.wait_beside("a", "movie 1:40");
        test.click("play movie");
        test.play_until("it plays", |test| {
            test.film().0 > Duration::from_millis(200)
        });
        assert_eq!(test.sounds.loud(), 0);
        test.click("mute movie");
        test.play_until("sound", |test| test.sounds.loud() > 0);
    }

    #[gpui::test]
    fn the_preview_beside_lets_a_deleted_file_go(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set(r"C:\a", Answer::names(&["1", "2", "3"]));
        test.previews.set(r"C:\a\3", "last");
        test.go(r"C:\a");
        test.keys("end");
        test.wait_beside("3", "last");
        test.source.set(r"C:\a", Answer::names(&["1", "2"]));
        test.keys("f5");
        test.until("the other files", |workspace, cx| {
            browser(workspace, cx).len() == 2
        });
        test.cx.run_until_parked();
        let shown = test.beside();
        assert!(shown.is_none_or(|(name, _)| name != "3"));
    }

    #[gpui::test]
    fn a_picture_beside_is_made_again_for_more_room(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.resize(1400.0, 700.0);
        test.previews.set(r"C:\note", PNG);
        test.keys("end");
        test.wait_beside("note", "400 × 300");
        let first = test.previews.drawn();
        assert_eq!(first.len(), 1);
        for _ in 0..3 {
            let from = test.bounds("preview divider").center();
            test.drag(from, point(from.x - px(30.0), from.y));
        }
        // What was there stays until then.
        assert_eq!(test.beside().unwrap().1, "400 × 300");
        let start = Instant::now();
        while test.previews.drawn().len() < 2 {
            assert!(start.elapsed() < Duration::from_secs(10));
            test.cx.executor().advance_clock(Duration::from_millis(10));
            test.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(1));
        }
        test.wait_beside("note", "400 × 300");
        let drawn = test.previews.drawn();
        assert_eq!(drawn.len(), 2, "{drawn:?}");
        assert!(drawn[1].0 > drawn[0].0);
        assert_eq!(drawn[1].1, drawn[0].1);
    }

    #[gpui::test]
    fn the_preview_beside_can_be_wider(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.resize(1400.0, 700.0);
        let before = test.bounds("preview pane");
        assert_eq!(before.right(), px(1400.0));
        let from = test.bounds("preview divider").center();
        let to = point(from.x - px(100.0), from.y);
        test.drag(from, to);
        let after = test.bounds("preview pane");
        assert_eq!(after.size.width, before.size.width + px(100.0));
        assert_eq!(after.right(), px(1400.0));
        // The list keeps what it needs.
        let from = test.bounds("preview divider").center();
        test.drag(from, point(px(0.0), from.y));
        assert!(test.bounds("preview pane").size.width <= px(600.0));
    }

    #[gpui::test]
    fn the_list_of_drives_names_them_like_the_side(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.source.set_drives(Answer::names(&["C:", "X:"]));
        test.click("head PC này");
        test.ready();
        let names = test.workspace.read_with(test.cx, |workspace, cx| {
            let view = workspace.active_view().read(cx);
            [0, 1].map(|position| view.row_name(position, cx).unwrap())
        });
        assert_eq!(names, ["Windows (C:)", "X:"]);
    }

    #[gpui::test]
    fn a_long_address_shows_its_end(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        let parts: Vec<_> = (0..20).map(|ix| format!("folder number {ix}")).collect();
        let deep = format!(r"C:\{}", parts.join("\\"));
        test.source.set(&deep, Answer::names(&["x"]));
        for width in [1400.0, 640.0] {
            test.resize(width, 500.0);
            test.go(&deep);
            let last = test.bounds("part folder number 19");
            assert!(last.right() <= test.bounds("parts").right());
            assert!(!test.is_shown("part folder number 0"));
        }
        test.source
            .set(r"C:\folder number 0", Answer::names(&["found"]));
        test.click("button Các thư mục phía trên");
        assert_eq!(test.menu().last().unwrap(), "PC này");
        for key in ["end", "up", "up", "enter"] {
            test.press(key);
        }
        test.ready();
        assert_eq!(test.shown(), ["found"]);
    }

    #[gpui::test]
    fn the_empty_part_of_the_address_takes_typing(cx: &mut TestAppContext) {
        let mut test = Test::new(cx);
        test.go(r"C:\a");
        let parts = test.bounds("parts");
        let empty = point(parts.right() - px(10.0), parts.center().y);
        test.cx.simulate_click(empty, Modifiers::default());
        assert!(!test.is_shown("parts"));
        test.cx.simulate_input(r"C:\b");
        test.keys("enter");
        assert_eq!(test.shown(), ["b1"]);
        assert!(test.is_shown("parts"));

        // Half typed and left, it starts from where one is.
        test.keys("ctrl-l");
        test.cx.simulate_input("half");
        test.click("row 0");
        test.keys("ctrl-l right");
        test.cx.simulate_input(r"\.");
        test.keys("enter");
        assert_eq!(test.place(), folder(r"C:\b"));
    }
}
