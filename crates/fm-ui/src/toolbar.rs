//! What is above the list: the address, the buttons and their menus, and the menu of the
//! list itself.

use std::cell::Cell;
use std::rc::Rc;

use fm_core::{Location, Pick, Sort, SortBy};
use fm_engine::{ArchiveKind, Tool, UnpackTo};
use gpui::{
    AnyElement, App, Bounds, Context, Entity, Focusable, MouseButton, MouseDownEvent, Pixels,
    Point, Render, Role, SharedString, TextRun, Window, canvas, div, font, point, prelude::*, px,
};

use crate::browser::{Browser, Subject};
use crate::browser_view::{BrowserView, BrowserViewEvent, ICON_SIZE, ICONS, ROW_HEIGHT, picture};
use crate::command::Command;
use crate::crumbs::{Crumb, crumbs, first_shown};
use crate::menu::{Choice, Entry, Mark, MenuEvent, MenuView};
use crate::text;
use crate::theme::Theme;

const BUTTON: f32 = 32.0;
const GAP: f32 = 4.0;
const PADDING: f32 = 8.0;

/// A part of the address longer than this is cut off.
const LONGEST_CRUMB: f32 = 220.0;
/// The arrow before a part, and the space around its name.
const AROUND_CRUMB: f32 = 28.0 + GAP;
/// The icon before the first part, and the empty space after the last one for a click that
/// is about none of them.
const AROUND_CRUMBS: f32 = 64.0;

/// From this width on the buttons have words.
const WIDE: f32 = 700.0;
/// Below this width all menus are in one.
const NARROW: f32 = 460.0;
/// Below this width the address needs the room of all that has a key as well.
const TIGHT: f32 = 400.0;

const ICON_BACK: &str = "\u{E72B}";
const ICON_FORWARD: &str = "\u{E72A}";
const ICON_UP: &str = "\u{E74A}";
const ICON_NEXT_PART: &str = "\u{E76C}";
const ICON_OPENS_MENU: &str = "\u{E70D}";
const ICON_NEW: &str = "\u{E710}";
const ICON_SORT: &str = "\u{E8CB}";
const ICON_VIEW: &str = "\u{E8FD}";
const ICON_MORE: &str = "\u{E712}";
const ICON_FOLDER: &str = "\u{E8B7}";

/// The buttons that open a menu, and the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKind {
    Sort,
    View,
    More,
    /// The parts of the address that had no room.
    Parts,
    /// What a right click opens.
    List,
}

/// The menu on the screen.
pub struct OpenMenu {
    kind: MenuKind,
    view: Entity<MenuView>,
    /// What the commands are about, as it was when the menu opened.
    subject: Subject,
}

#[derive(Default)]
pub struct Toolbar {
    menu: Option<OpenMenu>,
    /// The menu that the mouse button now down has closed. Letting go opens it not again.
    closing: Option<MenuKind>,
    /// Where the buttons with menus are, in the order of [`MenuKind`].
    spots: [Rc<Cell<Bounds<Pixels>>>; 4],
}

impl Toolbar {
    pub fn has_menu(&self) -> bool {
        self.menu.is_some()
    }
}

/// Says what a button without words does, and which keys do the same.
struct Tip {
    label: SharedString,
    keys: &'static str,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div()
            .px_2()
            .py_1()
            .flex()
            .gap_2()
            .rounded(px(4.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.bar)
            .text_color(theme.text)
            .font_family("Segoe UI")
            .text_size(px(12.0))
            .child(self.label.clone())
            .when(!self.keys.is_empty(), |tip| {
                tip.child(div().text_color(theme.muted).child(self.keys))
            })
    }
}

fn button(
    icon: &'static str,
    label: impl Into<SharedString>,
    keys: &'static str,
    is_enabled: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let theme = Theme::of(cx);
    let label = label.into();
    div()
        .id(label.clone())
        .debug_selector(|| format!("button {label}"))
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_keyshortcuts(keys)
        .tooltip(move |_, cx| {
            let label = label.clone();
            cx.new(|_| Tip { label, keys }).into()
        })
        .h(px(BUTTON))
        .min_w(px(BUTTON))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .text_color(if is_enabled { theme.text } else { theme.border })
        .when(is_enabled, |button| {
            button.hover(|button| button.bg(theme.lit))
        })
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .child(div().font_family(ICONS).text_size(px(16.0)).child(icon))
}

impl BrowserView {
    // What the commands do.

    /// Whether a command would do anything now.
    fn allows(&self, command: Command, cx: &App) -> bool {
        let browser = self.browser.read(cx);
        let only = browser.only_chosen();
        let can_use = |tool| browser.can_use(tool);
        match command {
            Command::NewFolder | Command::Paste => browser.folder_for_new().is_ok(),
            Command::Cut | Command::Copy | Command::Recycle | Command::Erase => {
                browser.has_files_chosen()
            }
            Command::CopyAcross | Command::MoveAcross => {
                self.is_split() && browser.has_files_chosen()
            }
            Command::Rename => only.is_some() && browser.has_files_chosen(),
            Command::Open | Command::OpenPlace => only.is_some(),
            Command::OpenInTab => only
                .and_then(|position| browser.entry(position))
                .is_some_and(|entry| entry.is_folder()),
            Command::Preview => browser.focused().is_some() && browser.has_files_chosen(),
            Command::ChooseAll => browser.len() > 0,
            Command::FindBelow => *browser.location() != Location::Drives,
            Command::OpenWith => can_use(Tool::OpenWith),
            Command::Properties => can_use(Tool::Properties),
            Command::CopyPath => browser.has_chosen() || browser.location().path().is_some(),
            Command::MoreOptions => can_use(Tool::MoreOptions),
            Command::Terminal => can_use(Tool::Terminal),
            Command::UnpackHere | Command::UnpackToFolder => {
                self.has_archiver() && can_use(Tool::Unpack(UnpackTo::Here))
            }
            Command::PackRar | Command::PackZip => {
                self.has_archiver() && can_use(Tool::Pack(ArchiveKind::Rar))
            }
            Command::Refresh
            | Command::ToggleHidden
            | Command::ToggleSecondPane
            | Command::ToggleSidebar
            | Command::TogglePreviewPane
            | Command::Sort(_)
            | Command::Descending(_) => true,
        }
    }

    /// Does what a button or a menu says.
    fn act(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if !self.allows(command, cx) {
            return;
        }
        self.focus_list(window, cx);
        let sort = self.browser.read(cx).sort();
        match command {
            Command::Sort(by) if by == sort.by => {}
            Command::Sort(by) => self
                .browser
                .update(cx, |browser, cx| browser.sort_by(by, cx)),
            Command::Descending(descending) => self.browser.update(cx, |browser, cx| {
                browser.set_sort(Sort { descending, ..sort }, cx);
            }),
            // The window knows which pane this is, and sends what the key would send.
            _ => cx.emit(BrowserViewEvent::Act(command)),
        }
    }

    // The menus.

    fn open_menu(
        &mut self,
        kind: MenuKind,
        entries: Vec<Entry>,
        at: Point<Pixels>,
        starts_lit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_list(window, cx);
        let view = cx.new(|cx| MenuView::new(entries, at, starts_lit, window, cx));
        cx.subscribe_in(&view, window, |this, view, event, window, cx| {
            let menu = this.toolbar.menu.take_if(|menu| menu.view == *view);
            let Some(menu) = menu else {
                return;
            };
            cx.notify();
            if view.read(cx).has_keyboard(window) {
                this.focus_list(window, cx);
            }
            let MenuEvent::Chosen(choice) = event else {
                return;
            };
            match choice {
                Choice::Go(at) => this.go_to(at.clone(), window, cx),
                // The files may be others since the menu was drawn.
                Choice::Do(_) if menu.subject != this.browser.read(cx).subject() => {}
                Choice::Do(command) => this.act(*command, window, cx),
            }
        })
        .detach();
        let subject = self.browser.read(cx).subject();
        self.toolbar.menu = Some(OpenMenu {
            kind,
            view,
            subject,
        });
        cx.notify();
    }

    /// Closes the menu without a choice, and gives the list the keyboard if the menu had it.
    pub(crate) fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.toolbar.menu.take() {
            if menu.view.read(cx).has_keyboard(window) {
                self.focus_list(window, cx);
            }
            cx.notify();
        }
    }

    /// A menu about files that are not there any more would be about others now.
    pub(crate) fn close_outdated_menu(&mut self, cx: &mut Context<Self>) {
        let subject = self.browser.read(cx).subject();
        let is_outdated = |menu: &OpenMenu| menu.subject != subject;
        if let Some(menu) = self.toolbar.menu.as_ref().filter(|menu| is_outdated(menu)) {
            menu.view.update(cx, |_, cx| cx.emit(MenuEvent::Closed));
        }
    }

    fn sort_entries(&self, cx: &App) -> Vec<Entry> {
        let sort = self.browser.read(cx).sort();
        let mut columns = vec![SortBy::Name, SortBy::Modified, SortBy::Kind, SortBy::Size];
        if self.shows_results() {
            columns.insert(1, SortBy::Folder);
        }
        let mut entries: Vec<_> = columns
            .into_iter()
            .map(|by| Entry::marked(Command::Sort(by), Mark::Dot(by == sort.by), true))
            .collect();
        entries.push(Entry::Line);
        entries.extend([false, true].map(|descending| {
            let mark = Mark::Dot(descending == sort.descending);
            Entry::marked(Command::Descending(descending), mark, true)
        }));
        entries
    }

    fn view_entries(&self, cx: &App) -> Vec<Entry> {
        let hidden = Mark::Check(self.browser.read(cx).shows_hidden());
        vec![
            Entry::marked(Command::ToggleHidden, hidden, true),
            Entry::marked(
                Command::ToggleSecondPane,
                Mark::Check(self.is_split()),
                true,
            ),
            Entry::marked(
                Command::ToggleSidebar,
                Mark::Check(self.wants_sidebar()),
                true,
            ),
            Entry::marked(
                Command::TogglePreviewPane,
                Mark::Check(self.wants_preview()),
                true,
            ),
        ]
    }

    fn entries(&self, commands: &[Command], cx: &App) -> Vec<Entry> {
        let entry = |&command| Entry::new(command, self.allows(command, cx));
        commands.iter().map(entry).collect()
    }

    /// Only those that would do anything now.
    fn possible(&self, commands: &[Command], cx: &App) -> Vec<Entry> {
        let mut commands = commands.to_vec();
        commands.retain(|&command| self.allows(command, cx));
        self.entries(&commands, cx)
    }

    fn more_entries(&self, cx: &App) -> Vec<Entry> {
        let mut entries = self.entries(
            &[
                Command::ChooseAll,
                Command::Refresh,
                Command::FindBelow,
                Command::Erase,
            ],
            cx,
        );
        if self.width() < NARROW {
            entries.push(Entry::Line);
            entries.extend(self.sort_entries(cx));
            entries.push(Entry::Line);
            entries.extend(self.view_entries(cx));
        }
        entries
    }

    /// For the chosen files, or for the folder when none are.
    fn list_entries(&self, cx: &App) -> Vec<Entry> {
        let browser = self.browser.read(cx);
        if !browser.has_chosen() {
            let mut entries = self.entries(&[Command::NewFolder, Command::Paste], cx);
            entries.push(Entry::Line);
            entries.extend(self.entries(&[Command::ChooseAll, Command::Refresh], cx));
            entries.push(Entry::Line);
            entries.extend(self.view_entries(cx));
            entries.push(Entry::Line);
            entries.extend(self.possible(
                &[Command::CopyPath, Command::Terminal, Command::Properties],
                cx,
            ));
            return entries;
        }
        let mut entries = self.entries(&[Command::Open, Command::OpenInTab], cx);
        if self.shows_results() {
            entries.extend(self.entries(&[Command::OpenPlace], cx));
        }
        if *browser.location() == Location::Drives {
            entries.push(Entry::Line);
            entries.extend(self.possible(&[Command::Terminal, Command::Properties], cx));
            return entries;
        }
        entries.extend(self.possible(&[Command::OpenWith], cx));
        entries.extend(self.entries(&[Command::Preview], cx));
        entries.push(Entry::Line);
        entries.extend(self.entries(&[Command::Cut, Command::Copy, Command::CopyPath], cx));
        if self.is_split() {
            entries.extend(self.entries(&[Command::CopyAcross, Command::MoveAcross], cx));
        }
        entries.push(Entry::Line);
        entries.extend(self.entries(&[Command::Rename, Command::Recycle, Command::Erase], cx));
        entries.push(Entry::Line);
        let unpack = self.possible(&[Command::UnpackHere, Command::UnpackToFolder], cx);
        if unpack.is_empty() {
            entries.extend(self.possible(&[Command::PackRar, Command::PackZip], cx));
        }
        entries.extend(unpack);
        entries.extend(self.possible(&[Command::Terminal], cx));
        entries.extend(self.entries(&[Command::Properties, Command::MoreOptions], cx));
        entries
    }

    /// The row at a point of the window, if there is one.
    pub(crate) fn row_at(&self, at: Point<Pixels>, cx: &App) -> Option<usize> {
        let list = self.scroll.0.borrow().base_handle.clone();
        if !list.bounds().contains(&at) {
            return None;
        }
        let down = at.y - list.bounds().top() - list.offset().y;
        let row = (down / px(ROW_HEIGHT)).floor() as usize;
        (row < self.browser.read(cx).len()).then_some(row)
    }

    /// A right click: about the row it hits, together with the others if it is one of the
    /// chosen, or about the folder.
    pub(crate) fn right_click(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Else the list would take the keyboard from the menu again.
        window.prevent_default();
        let row = self.row_at(event.position, cx);
        self.focus_list(window, cx);
        self.browser.update(cx, |browser, cx| match row {
            Some(row) if browser.is_chosen(row) => browser.pick(row, Pick::Visit, cx),
            Some(row) => browser.pick(row, Pick::Only, cx),
            None => browser.choose_none(cx),
        });
        let entries = self.list_entries(cx);
        self.open_menu(MenuKind::List, entries, event.position, false, window, cx);
    }

    /// The same menu for the keyboard, below the row where that is.
    pub(crate) fn menu_by_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let list = self.scroll.0.borrow().base_handle.clone();
        let bounds = list.bounds();
        let browser = self.browser.read(cx);
        let row = browser.focused().filter(|_| browser.has_chosen());
        let down = row.map_or(px(0.0), |row| {
            px((row + 1) as f32 * ROW_HEIGHT) + list.offset().y
        });
        let down = down.clamp(px(0.0), bounds.size.height);
        let at = bounds.origin + point(px(40.0), down);
        let entries = self.list_entries(cx);
        self.open_menu(MenuKind::List, entries, at, true, window, cx);
    }

    /// A button that opens a menu below it.
    fn menu_button(
        &self,
        kind: MenuKind,
        icon: &'static str,
        label: &'static str,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let spot = Rc::clone(&self.toolbar.spots[kind as usize]);
        let is_open =
            move |this: &Self| this.toolbar.menu.as_ref().map(|menu| menu.kind) == Some(kind);
        let has_words = self.width() >= WIDE && matches!(kind, MenuKind::Sort | MenuKind::View);
        button(icon, label, "", true, cx)
            .aria_expanded(is_open(self))
            .when(is_open(self), |button| button.bg(Theme::of(cx).hovered))
            // The menu closes with any click beside it. One on its own button only closes it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, _| {
                    this.toolbar.closing = is_open(this).then_some(kind);
                }),
            )
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if this.toolbar.closing.take() == Some(kind) {
                        return;
                    }
                    let entries = match kind {
                        MenuKind::Sort => this.sort_entries(cx),
                        MenuKind::View => this.view_entries(cx),
                        MenuKind::More => this.more_entries(cx),
                        MenuKind::Parts => this.hidden_parts(window, cx),
                        MenuKind::List => this.list_entries(cx),
                    };
                    let spot = this.toolbar.spots[kind as usize].get();
                    let by_key = matches!(event, gpui::ClickEvent::Keyboard(_));
                    this.open_menu(kind, entries, spot.bottom_left(), by_key, window, cx);
                }),
            )
            .relative()
            .child(
                canvas(move |bounds, _, _| spot.set(bounds), |_, (), _, _| ())
                    .absolute()
                    .size_full(),
            )
            .when(has_words, |button| {
                button.px_2().gap_2().child(label).child(
                    div()
                        .font_family(ICONS)
                        .text_size(px(9.0))
                        .child(ICON_OPENS_MENU),
                )
            })
    }

    fn command_button(
        &self,
        command: Command,
        words: Option<&'static str>,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let is_enabled = self.allows(command, cx);
        let icon = match command {
            Command::NewFolder => ICON_NEW,
            _ => command.icon(),
        };
        let words = words.filter(|_| self.width() >= WIDE);
        button(icon, command.label(), command.keys(), is_enabled, cx)
            .when(is_enabled, |button| {
                button.on_click(cx.listener(move |this, _, window, cx| {
                    this.act(command, window, cx);
                }))
            })
            .when_some(words, |button, words| button.px_2().gap_2().child(words))
    }

    /// The row with what one can do here.
    pub(crate) fn command_bar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx);
        let line = || {
            div()
                .flex_none()
                .w(px(1.0))
                .h(px(20.0))
                .mx_1()
                .bg(theme.border)
        };
        let files = [
            Command::Cut,
            Command::Copy,
            Command::Paste,
            Command::Rename,
            Command::Recycle,
        ];
        let is_narrow = self.width() < NARROW;
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(44.0))
            .px_2()
            .overflow_hidden()
            .border_b_1()
            .border_color(theme.border)
            .child(self.command_button(Command::NewFolder, Some(text::NEW), cx))
            .when(!is_narrow, |bar| bar.child(line()))
            .children(files.map(|command| self.command_button(command, None, cx)))
            .when(self.is_split(), |bar| {
                bar.child(self.command_button(Command::CopyAcross, None, cx))
                    .child(self.command_button(Command::MoveAcross, None, cx))
            })
            .when(!is_narrow, |bar| {
                bar.child(line())
                    .child(self.menu_button(MenuKind::Sort, ICON_SORT, text::SORT, cx))
                    .child(self.menu_button(MenuKind::View, ICON_VIEW, text::VIEW, cx))
            })
            .child(self.menu_button(MenuKind::More, ICON_MORE, text::MORE, cx))
            .child(div().flex_1())
            .when(!is_narrow, |bar| {
                let words = Command::TogglePreviewPane.label();
                let is_on = self.wants_preview();
                bar.child(
                    self.command_button(Command::TogglePreviewPane, Some(words), cx)
                        .aria_toggled(is_on.into())
                        .when(is_on, |button| button.bg(theme.lit)),
                )
            })
    }

    // The address.

    fn filter_width(&self) -> f32 {
        match self.width() {
            ..TIGHT => 80.0,
            TIGHT..620.0 => 140.0,
            _ => 240.0,
        }
    }

    /// The parts of the address, and the first of them that has room.
    fn parts(&self, window: &Window, cx: &App) -> (Vec<Crumb>, usize) {
        let crumbs = crumbs(self.location(cx), self.places.read(cx));
        let widths: Vec<_> = crumbs
            .iter()
            .map(|crumb| {
                let run = TextRun {
                    len: crumb.name.len(),
                    font: font("Segoe UI"),
                    color: gpui::black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                // A name can hold anything, even a new line on a Linux system.
                let name = one_line(&crumb.name);
                let line = window
                    .text_system()
                    .shape_line(name, px(14.0), &[run], None);
                line.width.as_f32().min(LONGEST_CRUMB) + AROUND_CRUMB
            })
            .collect();
        let buttons = if self.is_tight() { 2.0 } else { 4.0 };
        let room = self.width()
            - 2.0 * PADDING
            - buttons * (BUTTON + GAP)
            - self.filter_width()
            - GAP
            - AROUND_CRUMBS;
        let first = first_shown(&widths, room, BUTTON + GAP);
        (crumbs, first)
    }

    fn hidden_parts(&self, window: &Window, cx: &App) -> Vec<Entry> {
        let (mut crumbs, first) = self.parts(window, cx);
        crumbs.truncate(first);
        let entry = |crumb: Crumb| Entry::Item {
            label: crumb.name,
            mark: Mark::None,
            is_enabled: true,
            choice: Choice::Go(crumb.at),
        };
        // The nearest one first, as in Explorer.
        crumbs.into_iter().rev().map(entry).collect()
    }

    fn address_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.address.focus_handle(cx).is_focused(window) {
            return self.address.clone().into_any_element();
        }
        let theme = Theme::of(cx);
        let (crumbs, first) = self.parts(window, cx);
        let at = self.location(cx).clone();
        let path = at.path().map(|path| path.display().to_string());
        let path = path.unwrap_or_else(|| text::DRIVES.to_owned());
        let icon = self.places.read(cx).icon(&at);
        let icon = self.icons.read(cx).find(&icon);
        let part = |(ix, crumb): (usize, Crumb)| {
            let at = crumb.at;
            div()
                .flex()
                .min_w_0()
                .items_center()
                .child(
                    div()
                        .flex_none()
                        .w(px(12.0))
                        .flex()
                        .justify_center()
                        .font_family(ICONS)
                        .text_size(px(8.0))
                        .text_color(theme.muted)
                        .child(ICON_NEXT_PART),
                )
                .child(
                    div()
                        .id(("part", ix))
                        .debug_selector(|| format!("part {}", crumb.name))
                        .role(Role::Link)
                        .aria_label(crumb.name.clone())
                        .min_w_0()
                        .max_w(px(LONGEST_CRUMB + 16.0))
                        .px_2()
                        .h(px(26.0))
                        .flex()
                        .items_center()
                        .rounded(px(4.0))
                        .hover(|part| part.bg(theme.lit))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.go_to(at.clone(), window, cx);
                        }))
                        .child(div().min_w_0().truncate().child(one_line(&crumb.name))),
                )
        };
        let shown = crumbs.into_iter().enumerate().skip(first);
        let shown: Vec<_> = shown.map(part).collect();
        div()
            .id("parts")
            .debug_selector(|| "parts".to_owned())
            .role(Role::Group)
            .aria_label(text::ADDRESS)
            .aria_description(path)
            .h(px(BUTTON))
            .w_full()
            .flex()
            .items_center()
            .pl_2()
            .gap_1()
            .overflow_hidden()
            .rounded(px(4.0))
            .bg(theme.field)
            .on_click(cx.listener(|this, _, window, cx| this.type_address(window, cx)))
            .when(!self.is_tight(), |bar| {
                bar.child(picture(icon, ICON_FOLDER, theme.folder, ICON_SIZE))
            })
            .when(first > 0, |bar| {
                bar.child(
                    // The click is not one on the empty space beside the parts.
                    div()
                        .id("hidden parts")
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(self.menu_button(
                            MenuKind::Parts,
                            ICON_MORE,
                            text::HIDDEN_PARTS,
                            cx,
                        )),
                )
            })
            .children(shown)
            .into_any_element()
    }

    pub(crate) fn type_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.address.focus_handle(cx).is_focused(window) {
            // What was half typed earlier is not where this is.
            self.show_address(cx);
        }
        self.address
            .update(cx, |address, cx| address.focus_all(window, cx));
        cx.notify();
    }

    fn is_tight(&self) -> bool {
        self.width() < TIGHT
    }

    fn way(
        &self,
        icon: &'static str,
        label: &'static str,
        keys: &'static str,
        is_enabled: bool,
        cx: &mut Context<Self>,
        act: fn(&mut Browser, &mut Context<Browser>),
    ) -> impl IntoElement + use<> {
        button(icon, label, keys, is_enabled, cx).when(is_enabled, |button| {
            button.on_click(cx.listener(move |this, _, _, cx| this.browser.update(cx, act)))
        })
    }

    /// The row with the ways to go, the address and the filter.
    pub(crate) fn bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let browser = self.browser.read(cx);
        let can_go_back = browser.can_go_back();
        let can_go_forward = browser.can_go_forward();
        let can_go_up = *browser.location() != Location::Drives;
        let theme = Theme::of(cx);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(GAP))
            .p(px(PADDING))
            .bg(theme.bar)
            .child(self.way(
                ICON_BACK,
                text::BACK,
                "Alt+←",
                can_go_back,
                cx,
                Browser::back,
            ))
            .when(!self.is_tight(), |bar| {
                bar.child(self.way(
                    ICON_FORWARD,
                    text::FORWARD,
                    "Alt+→",
                    can_go_forward,
                    cx,
                    Browser::forward,
                ))
            })
            .child(self.way(ICON_UP, text::UP, "Alt+↑", can_go_up, cx, Browser::up))
            .when(!self.is_tight(), |bar| {
                bar.child(self.command_button(Command::Refresh, None, cx))
            })
            .child(
                div()
                    .id("address")
                    .flex_1()
                    .min_w_0()
                    .child(self.address_bar(window, cx)),
            )
            .child(
                div()
                    .id("filter")
                    .w(px(self.filter_width()))
                    .flex_none()
                    .child(self.filter.clone()),
            )
    }

    pub(crate) fn menu(&self) -> Option<Entity<MenuView>> {
        self.toolbar.menu.as_ref().map(|menu| menu.view.clone())
    }
}

fn one_line(name: &SharedString) -> SharedString {
    if name.contains(['\n', '\r']) {
        name.replace(['\n', '\r'], " ").into()
    } else {
        name.clone()
    }
}
