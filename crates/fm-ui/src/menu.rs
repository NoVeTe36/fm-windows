//! A menu that opens over everything else, below a button or where the mouse is.

use fm_core::Location;
use gpui::{
    App, Context, EventEmitter, FocusHandle, KeyBinding, MouseButton, Pixels, Point, Render, Role,
    ScrollHandle, SharedString, Toggled, Window, actions, anchored, deferred, div, prelude::*, px,
};

use crate::browser_view::ICONS;
use crate::command::Command;
use crate::text;
use crate::theme::Theme;

actions!(menu, [Next, Previous, First, Last, Choose, Dismiss]);

const ROW_HEIGHT: f32 = 30.0;
const NARROWEST: f32 = 240.0;
/// Between the menu and the edge of the window.
const MARGIN: f32 = 8.0;
const ICON_CHECK: &str = "\u{E73E}";
const ICON_DOT: &str = "\u{E915}";

pub fn bind_keys(cx: &mut App) {
    let menu = Some("Menu");
    cx.bind_keys([
        KeyBinding::new("down", Next, menu),
        KeyBinding::new("tab", Next, menu),
        KeyBinding::new("up", Previous, menu),
        KeyBinding::new("shift-tab", Previous, menu),
        KeyBinding::new("home", First, menu),
        KeyBinding::new("end", Last, menu),
        KeyBinding::new("enter", Choose, menu),
        KeyBinding::new("space", Choose, menu),
        KeyBinding::new("escape", Dismiss, menu),
    ]);
}

/// What an entry leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Do(Command),
    Go(Location),
}

/// Whether an entry is the one in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// It is not one of those that can be in use.
    None,
    /// On or off, whatever the others are.
    Check(bool),
    /// One of several, of which only one is on.
    Dot(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Item {
        label: SharedString,
        mark: Mark,
        is_enabled: bool,
        choice: Choice,
    },
    Line,
}

impl Entry {
    pub fn new(command: Command, is_enabled: bool) -> Self {
        Self::marked(command, Mark::None, is_enabled)
    }

    pub fn marked(command: Command, mark: Mark, is_enabled: bool) -> Self {
        Self::Item {
            label: command.label().into(),
            mark,
            is_enabled,
            choice: Choice::Do(command),
        }
    }

    fn is_enabled(&self) -> bool {
        matches!(
            self,
            Self::Item {
                is_enabled: true,
                ..
            }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuEvent {
    Chosen(Choice),
    Closed,
}

pub struct MenuView {
    entries: Vec<Entry>,
    at: Point<Pixels>,
    handle: FocusHandle,
    /// The entry that Enter would choose.
    lit: Option<usize>,
    scroll: ScrollHandle,
}

impl EventEmitter<MenuEvent> for MenuView {}

impl MenuView {
    /// Opens with the keyboard, which goes to the first entry if `starts_lit`.
    pub fn new(
        entries: Vec<Entry>,
        at: Point<Pixels>,
        starts_lit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let handle = cx.focus_handle();
        window.focus(&handle, cx);
        // Also when the person goes to another program, as with every menu.
        cx.on_blur(&handle, window, |_, _, cx| cx.emit(MenuEvent::Closed))
            .detach();
        let mut menu = Self {
            entries,
            at,
            handle,
            lit: None,
            scroll: ScrollHandle::new(),
        };
        if starts_lit {
            menu.step(true, cx);
        }
        menu
    }

    pub fn has_keyboard(&self, window: &Window) -> bool {
        self.handle.is_focused(window)
    }

    /// The words of the entry that Enter would choose.
    #[cfg(test)]
    pub fn lit(&self) -> Option<&SharedString> {
        match self.entries.get(self.lit?)? {
            Entry::Item { label, .. } => Some(label),
            Entry::Line => None,
        }
    }

    #[cfg(test)]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Goes to the next entry that can be chosen, and around at the ends.
    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.entries.len();
        let by = if forward { 1 } else { count.saturating_sub(1) };
        let start = self.lit.unwrap_or(if forward { count - 1 } else { 0 });
        let mut order = (1..=count).map(|step| (start + step * by) % count);
        self.light(order.find(|&ix| self.entries[ix].is_enabled()), cx);
    }

    fn light(&mut self, lit: Option<usize>, cx: &mut Context<Self>) {
        self.lit = lit;
        if let Some(ix) = lit {
            self.scroll.scroll_to_item(ix);
        }
        cx.notify();
    }

    fn choose(&self, ix: usize, cx: &mut Context<Self>) {
        if let Some(Entry::Item {
            is_enabled: true,
            choice,
            ..
        }) = self.entries.get(ix)
        {
            cx.emit(MenuEvent::Chosen(choice.clone()));
        }
    }

    fn row(&self, ix: usize, entry: &Entry, cx: &Context<Self>) -> gpui::AnyElement {
        let theme = Theme::of(cx);
        let Entry::Item {
            label,
            mark,
            is_enabled,
            choice,
        } = entry
        else {
            let line = div().flex_none().h(px(1.0)).my_1().bg(theme.border);
            return line.into_any_element();
        };
        let (icon, keys) = match choice {
            Choice::Do(command) => (command.icon(), command.keys()),
            Choice::Go(_) => ("", ""),
        };
        let icon = match mark {
            Mark::None => icon,
            Mark::Check(true) => ICON_CHECK,
            Mark::Dot(true) => ICON_DOT,
            Mark::Check(false) | Mark::Dot(false) => "",
        };
        let toggled = |on| if on { Toggled::True } else { Toggled::False };
        div()
            .id(ix)
            .debug_selector(|| format!("item {label}"))
            .map(|row| match *mark {
                Mark::None => row.role(Role::MenuItem),
                Mark::Check(on) => row.role(Role::MenuItemCheckBox).aria_toggled(toggled(on)),
                Mark::Dot(on) => row.role(Role::MenuItemRadio).aria_toggled(toggled(on)),
            })
            .aria_label(label.clone())
            .aria_keyshortcuts(keys)
            .when(self.lit == Some(ix), |row| {
                row.aria_active_descendant().bg(theme.lit)
            })
            .flex_none()
            .h(px(ROW_HEIGHT))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(4.0))
            .when(!is_enabled, |row| row.text_color(theme.muted).opacity(0.6))
            .when(*is_enabled, |row| {
                row.on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if this.lit != Some(ix) {
                        this.lit = Some(ix);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.choose(ix, cx)))
            })
            .child(div().flex_none().w(px(20.0)).font_family(ICONS).child(icon))
            .child(div().flex_1().min_w_0().truncate().child(label.clone()))
            .child(
                div()
                    .flex_none()
                    .pl_4()
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child(keys),
            )
            .into_any_element()
    }
}

impl Render for MenuView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let highest = window.viewport_size().height - px(2.0 * MARGIN);
        let rows = self.entries.iter().enumerate();
        let rows: Vec<_> = rows.map(|(ix, entry)| self.row(ix, entry, cx)).collect();
        let menu = div()
            .id("menu")
            .debug_selector(|| "menu".to_owned())
            .role(Role::Menu)
            .aria_label(text::MENU)
            .key_context("Menu")
            .track_focus(&self.handle)
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &First, _, cx| {
                this.lit = None;
                this.step(true, cx);
            }))
            .on_action(cx.listener(|this, _: &Last, _, cx| {
                this.lit = None;
                this.step(false, cx);
            }))
            .on_action(cx.listener(|this, _: &Choose, _, cx| {
                if let Some(ix) = this.lit {
                    this.choose(ix, cx);
                }
            }))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(MenuEvent::Closed)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(MenuEvent::Closed)))
            // Nothing below it gets the mouse, and no click on it means the list.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .min_w(px(NARROWEST))
            .max_w(px(420.0))
            .max_h(highest)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .p_1()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.bar)
            .shadow_lg()
            .children(rows);
        deferred(
            anchored()
                .position(self.at)
                .snap_to_window_with_margin(px(MARGIN))
                .child(menu),
        )
    }
}
