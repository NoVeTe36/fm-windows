use std::sync::Arc;

use fm_core::Location;
use gpui::{
    AnyElement, AnyWindowHandle, App, Bounds, ClickEvent, Context, Entity, KeyBinding, MouseButton,
    MouseMoveEvent, Render, Role, ScrollHandle, SharedString, Task, Window, WindowBounds,
    WindowHandle, WindowOptions, actions, div, prelude::*, px, size,
};

use crate::browser::Services;
use crate::browser_view::{self, BrowserView, BrowserViewEvent, ICONS};
use crate::icon_cache::IconCache;
use crate::text;
use crate::theme::Theme;
use crate::workspace::{Tabs, split};

const TAB_WIDTH: f32 = 200.0;
const NARROWEST_TAB: f32 = 90.0;
const DIVIDER_WIDTH: f32 = 6.0;
const ICON_CLOSE: &str = "\u{E8BB}";
const ICON_ADD: &str = "\u{E710}";

/// Entries that tabs out of sight may keep in memory together.
const HIDDEN_ENTRIES: usize = 100_000;

/// Closed tabs that can be opened again.
const REMEMBERED: usize = 20;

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
    ]
);

pub fn bind_keys(cx: &mut App) {
    let window = Some("Workspace");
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
    ]);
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

/// The whole window: one or two panes, each with its tabs.
///
/// The keyboard is always in the active pane, and what is typed goes nowhere else.
pub struct WorkspaceView {
    services: Services,
    icons: Entity<IconCache>,
    /// One or two.
    panes: Vec<Pane>,
    active: usize,
    /// The part of the width for the first of two panes.
    split: f32,
    is_dragging: bool,
    closed: Vec<Location>,
    /// How often a tab went out of sight.
    left: u64,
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
        let first = Self::tab(&services, &icons, start, window, cx);
        let workspace = Self {
            services,
            icons,
            panes: vec![Pane::new(first)],
            active: 0,
            split: 0.5,
            is_dragging: false,
            closed: Vec::new(),
            left: 0,
        };
        workspace.arrive(window, cx);
        workspace
    }

    pub(crate) fn active_view(&self) -> &Entity<BrowserView> {
        self.panes[self.active].view()
    }

    fn tab(
        services: &Services,
        icons: &Entity<IconCache>,
        at: Location,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let view = cx.new(|cx| BrowserView::new(services.clone(), icons.clone(), at, cx));
        cx.subscribe_in(&view, window, |this, view, event, window, cx| match event {
            BrowserViewEvent::Moved => {
                if view == this.active_view() {
                    this.show_title(window, cx);
                }
                cx.notify();
            }
            BrowserViewEvent::OpenInTab(folder) => this.open(folder.clone(), window, cx),
        })
        .detach();
        let browser = view.read(cx).browser.clone();
        // A tab may finish reading only after it was left.
        cx.observe(&browser, |this, _, cx| this.save_memory(cx))
            .detach();
        Tab { view, left_at: 0 }
    }

    fn show_title(&self, window: &mut Window, cx: &App) {
        window.set_window_title(&title(self.active_view().read(cx).location(cx)));
    }

    /// Before another tab or pane becomes the active one.
    fn leave(&self, window: &Window, cx: &mut Context<Self>) {
        self.active_view()
            .update(cx, |view, cx| view.leave(window, cx));
    }

    /// After another tab or pane became the active one.
    fn arrive(&self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = &self.panes[self.active];
        pane.scroll.scroll_to_item(pane.tabs.active_ix());
        pane.view().update(cx, |view, cx| view.focus(window, cx));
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
        let tab = Self::tab(&self.services, &self.icons, at, window, cx);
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
        } else {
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
        self.is_dragging = false;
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
        let tab = Self::tab(&self.services, &self.icons, here, window, cx);
        self.panes.push(Pane::new(tab));
        self.active = 1;
        self.arrive(window, cx);
    }

    fn activate(&mut self, pane: usize, window: &mut Window, cx: &mut Context<Self>) {
        if pane != self.active && pane < self.panes.len() {
            self.leave(window, cx);
            self.active = pane;
            self.arrive(window, cx);
        }
    }

    fn drag(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_dragging {
            return;
        }
        if event.pressed_button == Some(MouseButton::Left) {
            self.split = event.position.x / window.viewport_size().width;
        } else {
            // The button came up outside of the window.
            self.is_dragging = false;
        }
        cx.notify();
    }

    fn tab_strip(&self, pane_ix: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx);
        let pane = &self.panes[pane_ix];
        let count = pane.tabs.len();
        let tabs: Vec<_> = pane
            .tabs
            .iter()
            .enumerate()
            .map(|(ix, tab)| {
                let name = title(tab.view.read(cx).location(cx));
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
                    .gap_1()
                    .pl_3()
                    .pr_1()
                    .rounded_t(px(6.0))
                    .map(|tab| {
                        if is_active {
                            tab.bg(theme.background)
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
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(close)
            })
            .collect();
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(36.0))
            .pt_1()
            .px_1()
            .bg(theme.bar)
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
    }

    fn pane(&self, ix: usize, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx);
        let is_split = self.panes.len() == 2;
        let is_active = ix == self.active;
        let view = self.panes[ix].view().clone();
        view.update(cx, |view, _| view.set_width(width));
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
            .child(self.tab_strip(ix, cx))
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
                cx.listener(|this, _, _, _| this.is_dragging = true),
            )
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.split = 0.5;
                    cx.notify();
                }
            }))
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let width = window.viewport_size().width.as_f32();
        let is_split = self.panes.len() == 2;
        let at = split(self.split, width);
        let first = if is_split {
            width * at - DIVIDER_WIDTH / 2.0
        } else {
            width
        };
        let mut content = vec![self.pane(0, first, cx)];
        if is_split {
            content.push(self.divider(at, cx).into_any_element());
            content.push(self.pane(1, width - first - DIVIDER_WIDTH, cx));
        }
        div()
            .key_context("Workspace")
            .size_full()
            .flex()
            .bg(theme.background)
            .text_color(theme.text)
            .font_family("Segoe UI")
            .text_size(px(14.0))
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
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.is_dragging = false),
            )
            .children(content)
    }
}

/// The folder's own name; the whole path for a drive or a share.
fn title(location: &Location) -> SharedString {
    let Some(path) = location.path() else {
        return text::DRIVES.into();
    };
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned().into()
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

    use fm_core::Collation;
    use fm_engine::{Change, DateText, Lister, OpenError, Opener, Watcher};
    use fm_testkit::{Answer, FakeIcons, FakeSource, FakeWatch, Gate, folder};
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point};

    use super::*;
    use crate::browser::{Browser, Status};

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
    }
    impl DateText for Plain {
        fn date(&self, _: i64) -> String {
            String::new()
        }
    }

    struct Test<'a> {
        source: Arc<FakeSource>,
        watch: Arc<FakeWatch>,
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
            let services = Services {
                lister: Lister::new(source.clone()),
                watcher: Watcher::new(watch.clone()),
                names: Arc::new(Plain),
                opener: Arc::new(Plain),
                dates: Arc::new(Plain),
                icons: Arc::new(FakeIcons::default()),
            };
            let (workspace, cx) = cx.add_window_view(|window, cx| {
                WorkspaceView::new(services, folder(r"C:\"), window, cx)
            });
            let mut test = Self {
                source,
                watch,
                workspace,
                cx,
            };
            test.ready();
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
                        let name = title(tab.view.read(cx).location(cx));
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
                if browser.selected() == Some(position) {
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
        assert_eq!(test.tabs(), [r"C:\ [b]"]);
        assert_eq!(test.shown(), ["b1"]);
        // A file has no tab of its own.
        test.keys("home ctrl-enter");
        assert_eq!(test.tabs(), [r"C:\ [b]"]);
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
        assert_eq!(test.tabs(), [r"a [C:\]"]);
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
        assert_eq!(test.tabs(), [r"[C:\]"]);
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
                (browser.len(), browser.selected())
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
            .simulate_click(point(px(30.0), px(300.0)), Modifiers::default());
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
        assert_eq!(test.tabs(), [r"[C:\]"]);
        test.keys("down");
        assert_eq!(test.shown(), ["[a]", "b", "c", "note"]);

        assert_eq!(test.cx.windows().len(), 1);
        test.cx.simulate_keystrokes("ctrl-w");
        assert_eq!(test.cx.windows().len(), 0);
    }
}
