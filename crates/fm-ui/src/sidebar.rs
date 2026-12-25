//! The list of places at the side of the window.

use fm_core::Location;
use fm_engine::{IconKey, Place, PlaceGroup};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, MouseButton, Render, Role, SharedString, Window,
    div, prelude::*, px,
};

use crate::browser_view::{ICON_SIZE, ICONS, picture};
use crate::icon_cache::IconCache;
use crate::places::Places;
use crate::text;
use crate::theme::Theme;

pub const WIDTH: f32 = 210.0;
const ROW_HEIGHT: f32 = 30.0;

const ICON_OPEN: &str = "\u{E70D}";
const ICON_SHUT: &str = "\u{E76C}";
const ICON_PIN: &str = "\u{E718}";
const ICON_COMPUTER: &str = "\u{E7F4}";
const ICON_NETWORK: &str = "\u{E968}";
const ICON_LINUX: &str = "\u{E756}";
const ICON_FOLDER: &str = "\u{E8B7}";
const ICON_DRIVE: &str = "\u{EDA2}";

/// What the person wants from the list of places.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarEvent {
    Go(Location),
    OpenInTab(Location),
    /// There is no list of all computers, so they want to type one.
    TypeNetwork,
}

pub struct Sidebar {
    places: Entity<Places>,
    icons: Entity<IconCache>,
    /// Groups without their places, by the order in [`PlaceGroup::ALL`].
    shut: Vec<PlaceGroup>,
    /// Where the active list is.
    here: Location,
}

impl EventEmitter<SidebarEvent> for Sidebar {}

/// A row with the name of a group.
struct Head {
    group: PlaceGroup,
    name: &'static str,
    icon: IconKey,
    symbol: &'static str,
}

impl Sidebar {
    pub fn new(places: Entity<Places>, icons: Entity<IconCache>, cx: &mut Context<Self>) -> Self {
        cx.observe(&places, |_, _, cx| cx.notify()).detach();
        cx.observe(&icons, |_, _, cx| cx.notify()).detach();
        Self {
            places,
            icons,
            shut: Vec::new(),
            here: Location::Drives,
        }
    }

    /// Called for each frame before this is drawn.
    pub fn set_here(&mut self, here: &Location) {
        if self.here != *here {
            self.here = here.clone();
        }
    }

    pub fn leave(&self, cx: &mut Context<Self>) {
        let who = cx.entity_id();
        self.icons.update(cx, |icons, _| icons.leave(who));
    }

    fn toggle(&mut self, group: PlaceGroup, cx: &mut Context<Self>) {
        match self.shut.iter().position(|&shut| shut == group) {
            Some(ix) => drop(self.shut.remove(ix)),
            None => self.shut.push(group),
        }
        cx.notify();
    }

    /// The place that is marked. Nothing in a group that is shut.
    fn current(&self, cx: &Context<Self>) -> Option<(PlaceGroup, usize)> {
        self.places.read(cx).nearest(&self.here)
    }

    fn row(is_here: bool, theme: Theme) -> gpui::Div {
        div()
            .mx_1()
            .h(px(ROW_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .pr_2()
            .rounded(px(4.0))
            .when(is_here, |row| row.bg(theme.selected_inactive))
            .when(!is_here, |row| row.hover(|row| row.bg(theme.hovered)))
    }

    fn place(
        &self,
        group: PlaceGroup,
        number: usize,
        place: &Place,
        is_here: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = Theme::of(cx);
        let (go, open) = (place.at.clone(), place.at.clone());
        let symbol = match group {
            PlaceGroup::Drives => ICON_DRIVE,
            PlaceGroup::Linux => ICON_LINUX,
            PlaceGroup::Network | PlaceGroup::Pinned => ICON_FOLDER,
        };
        let is_pinned = group == PlaceGroup::Pinned;
        let image = self.icons.read(cx).find(&place.icon);
        Self::row(is_here, theme)
            .id((group_id(group), number))
            .debug_selector(|| format!("place {}", place.name))
            .role(Role::TreeItem)
            .aria_label(place.name.clone())
            .aria_level(if is_pinned { 1 } else { 2 })
            .aria_selected(is_here)
            .pl(px(if is_pinned { 28.0 } else { 40.0 }))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(SidebarEvent::Go(go.clone()))))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_, _, _, cx| cx.emit(SidebarEvent::OpenInTab(open.clone()))),
            )
            .child(picture(image, symbol, theme.folder, ICON_SIZE))
            .child(name(place.name.clone().into()))
            .when(is_pinned, |row| {
                row.child(
                    div()
                        .flex_none()
                        .font_family(ICONS)
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child(ICON_PIN),
                )
            })
            .into_any_element()
    }

    fn head(&self, head: Head, is_here: bool, cx: &Context<Self>) -> AnyElement {
        let theme = Theme::of(cx);
        let group = head.group;
        let is_open = !self.shut.contains(&group);
        let has_places = self.places.read(cx).group(group).next().is_some();
        let image = self.icons.read(cx).find(&head.icon);
        let arrow = div()
            .id((group_id(group), usize::MAX))
            .debug_selector(|| format!("arrow {}", head.name))
            .role(Role::Button)
            .aria_label(text::fold(head.name, is_open))
            .aria_expanded(is_open)
            .flex_none()
            .w(px(20.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .font_family(ICONS)
            .text_size(px(9.0))
            .text_color(theme.muted)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle(group, cx);
            }))
            .child(if is_open { ICON_OPEN } else { ICON_SHUT });
        Self::row(is_here, theme)
            .id(head.name)
            .debug_selector(|| format!("head {}", head.name))
            .role(Role::TreeItem)
            .aria_label(head.name)
            .aria_level(1)
            .aria_selected(is_here)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, _, _, cx| match group {
                PlaceGroup::Drives => cx.emit(SidebarEvent::Go(Location::Drives)),
                PlaceGroup::Network => cx.emit(SidebarEvent::TypeNetwork),
                PlaceGroup::Pinned | PlaceGroup::Linux => this.toggle(group, cx),
            }))
            .child(if has_places {
                arrow.into_any_element()
            } else {
                div().flex_none().w(px(20.0)).into_any_element()
            })
            .child(picture(image, head.symbol, theme.accent, ICON_SIZE))
            .child(name(head.name.into()))
            .into_any_element()
    }
}

fn name(name: SharedString) -> impl IntoElement {
    div().flex_1().min_w_0().truncate().child(name)
}

fn group_id(group: PlaceGroup) -> &'static str {
    match group {
        PlaceGroup::Pinned => "pinned",
        PlaceGroup::Drives => "drives",
        PlaceGroup::Network => "network",
        PlaceGroup::Linux => "linux",
    }
}

fn head_of(group: PlaceGroup) -> Option<Head> {
    let (name, icon, symbol) = match group {
        PlaceGroup::Pinned => return None,
        PlaceGroup::Drives => (text::DRIVES, IconKey::Computer, ICON_COMPUTER),
        PlaceGroup::Network => (text::NETWORK, IconKey::Network, ICON_NETWORK),
        PlaceGroup::Linux => (text::LINUX, IconKey::Folder, ICON_LINUX),
    };
    Some(Head {
        group,
        name,
        icon,
        symbol,
    })
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let current = self.current(cx);
        let places = self.places.read(cx);
        let mut keys = vec![IconKey::Computer, IconKey::Network, IconKey::Folder];
        let mut rows = Vec::new();
        for group in PlaceGroup::ALL {
            let is_empty = places.group(group).next().is_none();
            if is_empty && matches!(group, PlaceGroup::Pinned | PlaceGroup::Linux) {
                continue;
            }
            let is_shut = self.shut.contains(&group);
            if let Some(head) = head_of(group) {
                let is_here = match current {
                    // Shut, the group stands for what is in it.
                    Some((in_group, _)) => is_shut && in_group == group,
                    None => group == PlaceGroup::Drives && self.here == Location::Drives,
                };
                rows.push(self.head(head, is_here, cx));
                if is_shut {
                    continue;
                }
            }
            for (number, place) in places.group(group).enumerate() {
                keys.push(place.icon.clone());
                let is_here = current == Some((group, number));
                rows.push(self.place(group, number, place, is_here, cx));
            }
            if group == PlaceGroup::Pinned {
                let line = div().flex_none().h(px(1.0)).mx_3().my_2().bg(theme.border);
                rows.push(line.into_any_element());
            }
        }
        let size = (ICON_SIZE * window.scale_factor()).round() as u32;
        let who = cx.entity_id();
        self.icons
            .update(cx, |icons, cx| icons.show(who, &keys, size, cx));
        div()
            .id("places")
            .debug_selector(|| "places".to_owned())
            .role(Role::Tree)
            .aria_label(text::PLACES)
            .flex_none()
            .w(px(WIDTH))
            .h_full()
            .py_2()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(theme.border)
            .children(rows)
    }
}
