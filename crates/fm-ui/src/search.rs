//! Searching below the folder of a tab: the field for the name, and going to what was found
//! and back.

use std::path::Path;
use std::time::Duration;

use fm_core::Location;
use gpui::{
    App, AppContext, Context, Entity, Focusable, IntoElement, ParentElement, Pixels, Role,
    SharedString, Styled, Task, Window, div, prelude::*, px,
};

use crate::browser::{Browser, Notice};
use crate::browser_view::{BrowserView, FindBelow, Part};
use crate::text;
use crate::text_input::{Changed, TextInput};
use crate::theme::Theme;

/// How long after the last letter a search begins by itself.
const LETTERS_APART: Duration = Duration::from_millis(300);

/// A search in a tab, from the open field on.
pub struct Searching {
    pub field: Entity<TextInput>,
    /// The folder, while the list shows what was found.
    pub folder: Option<Left>,
    /// Whether searching here bothers no server. Not known at once.
    is_near: Option<bool>,
    /// The search that begins when no letter follows.
    beginning: Option<Task<()>>,
    _asking: Task<()>,
}

/// The list of the folder, as it was left.
pub struct Left {
    pub browser: Entity<Browser>,
    filter: SharedString,
    seen_from: usize,
    seen_offset: Pixels,
    seen: Vec<Vec<u16>>,
}

impl BrowserView {
    pub(crate) fn find_below(
        &mut self,
        _: &FindBelow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(searching) = &self.searching {
            searching
                .field
                .update(cx, |field, cx| field.focus_all(window, cx));
            cx.notify();
            return;
        }
        let Some(root) = self.location(cx).path().map(Path::to_owned) else {
            self.browser.update(cx, |browser, cx| {
                browser.show_notice(Notice::NoSearchHere, cx);
            });
            return;
        };
        self.browser.update(cx, Browser::clear_notice);
        let field = cx.new(|cx| {
            let mut field = TextInput::new(text::SEARCH, Role::SearchInput, cx);
            field.focus_all(window, cx);
            field
        });
        cx.subscribe(&field, |this, _, _: &Changed, cx| this.search_soon(cx))
            .detach();
        let finder = self.services.finder.clone();
        let is_near = cx.background_spawn(async move { finder.is_near(&root) });
        let asking = cx.spawn(async move |this, cx| {
            let is_near = is_near.await;
            // Fails only when the tab is gone.
            let _ = this.update(cx, |this, cx| {
                if let Some(searching) = &mut this.searching {
                    searching.is_near = Some(is_near);
                    this.search_soon(cx);
                    cx.notify();
                }
            });
        });
        self.searching = Some(Searching {
            field,
            folder: None,
            is_near: None,
            beginning: None,
            _asking: asking,
        });
        cx.notify();
    }

    pub(crate) fn is_in_search(&self, window: &Window, cx: &App) -> bool {
        self.searching
            .as_ref()
            .is_some_and(|searching| searching.field.focus_handle(cx).is_focused(window))
    }

    /// Whether the list shows what a search found.
    pub(crate) fn shows_results(&self) -> bool {
        self.searching
            .as_ref()
            .is_some_and(|searching| searching.folder.is_some())
    }

    /// Begins to search once no more letters come, where that bothers no server.
    fn search_soon(&mut self, cx: &mut Context<Self>) {
        let Some(searching) = &mut self.searching else {
            return;
        };
        searching.beginning = None;
        if searching.field.read(cx).text().trim().is_empty() {
            self.show_folder(cx);
            return;
        }
        if searching.is_near != Some(true) {
            return;
        }
        let pause = cx.background_executor().timer(LETTERS_APART);
        searching.beginning = Some(cx.spawn(async move |this, cx| {
            pause.await;
            // Fails only when the tab is gone.
            let _ = this.update(cx, |this, cx| this.search_now(cx));
        }));
    }

    pub(crate) fn search_now(&mut self, cx: &mut Context<Self>) {
        let Some(searching) = &mut self.searching else {
            return;
        };
        searching.beginning = None;
        let wanted = searching.field.read(cx).text();
        let wanted = wanted.trim();
        if wanted.is_empty() {
            return;
        }
        if searching.folder.is_some() {
            self.browser
                .update(cx, |browser, cx| browser.search_for(wanted, cx));
            return;
        }
        let root = self.browser.read(cx).location().clone();
        let shows_hidden = self.browser.read(cx).shows_hidden();
        let services = self.services.clone();
        let results = cx.new(|cx| Browser::search(services, root, wanted, shows_hidden, cx));
        Self::follow_browser(&results, cx);
        let browser = std::mem::replace(&mut self.browser, results);
        browser.update(cx, |browser, cx| browser.set_visible(false, cx));
        self.stop_naming();
        let filter = self.filter.read(cx).text();
        self.filter.update(cx, |field, cx| field.set_text("", cx));
        let seen_from = self.seen_from;
        let seen = std::mem::take(&mut self.seen);
        let seen_offset = self.scroll_to(0, px(0.0), Vec::new());
        if let Some(searching) = &mut self.searching {
            searching.folder = Some(Left {
                browser,
                filter,
                seen_from,
                seen_offset,
                seen,
            });
        }
        cx.notify();
    }

    /// Puts the folder back into the list the way it was.
    fn show_folder(&mut self, cx: &mut Context<Self>) {
        let folder = self
            .searching
            .as_mut()
            .and_then(|searching| searching.folder.take());
        let Some(folder) = folder else {
            return;
        };
        self.stop_naming();
        self.browser.update(cx, |browser, _| browser.close());
        self.browser = folder.browser;
        self.filter
            .update(cx, |field, cx| field.set_text(folder.filter, cx));
        self.scroll_to(folder.seen_from, folder.seen_offset, folder.seen);
        self.browser
            .update(cx, |browser, cx| browser.set_visible(true, cx));
        cx.notify();
    }

    pub(crate) fn stop_searching(&mut self, cx: &mut Context<Self>) {
        self.show_folder(cx);
        if self.searching.take().is_some() {
            self.left_in = Part::List;
            cx.notify();
        }
    }

    /// Goes from what was found back to the folder, and on from there.
    pub(crate) fn leave_results(
        &mut self,
        to: Option<(Location, Option<Vec<u16>>)>,
        cx: &mut Context<Self>,
    ) {
        self.stop_searching(cx);
        self.browser.update(cx, |browser, cx| match to {
            Some((folder, Some(name))) => browser.go_to_file(folder, name, cx),
            Some((to, None)) => browser.go(to, cx),
            None => {}
        });
    }

    /// The field for what to search, above the list.
    pub(crate) fn search_field(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let searching = self.searching.as_ref()?;
        let theme = Theme::of(cx);
        let hint = match searching.is_near {
            Some(true) => text::SEARCH_HINT,
            _ => text::SEARCH_HINT_FAR,
        };
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .pb_2()
                .bg(theme.bar)
                .child(
                    div()
                        .id("search")
                        .flex_1()
                        .min_w_0()
                        .child(searching.field.clone()),
                )
                .child(div().flex_none().text_color(theme.muted).child(hint)),
        )
    }
}
