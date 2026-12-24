//! What a preview shows, and how it follows the list behind it.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fm_core::{Entry, Location, TextFile};
use fm_engine::{IconKey, IconLoader, Preview, PreviewError, Previews, icon_key};
use gpui::{
    Context, Entity, EntityId, EventEmitter, Pixels, RenderImage, ScrollStrategy, Task,
    UniformListScrollHandle, Window, prelude::*, px,
};

use crate::browser::{Browser, Services};
use crate::browser_view::{BrowserView, symbol};
use crate::icon_cache::render_image;
use crate::text;

/// Most files are there sooner, and words that come and go only disturb.
const SLOW: Duration = Duration::from_millis(200);

/// Files that come one after another faster than this are only passed by, as with an arrow
/// that is held down. Then only the one is read that the keyboard rests at.
const PASSING: Duration = Duration::from_millis(150);
const REST: Duration = Duration::from_millis(80);

/// The part of the window that a preview takes, each way.
pub(crate) const PART: f32 = 0.8;

pub(crate) const LINE_HEIGHT: f32 = 20.0;
pub(crate) const LARGE_ICON: f32 = 96.0;

/// The preview is of no use any more.
pub struct Over;

/// What the list knows about a file.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct About {
    pub(crate) name: String,
    /// Kind, mark, size and date.
    pub(crate) facts: String,
    pub(crate) symbol: &'static str,
    path: PathBuf,
    folder: Location,
    raw_name: Vec<u16>,
    icon: IconKey,
    /// Changes when the content does.
    version: (i64, u64, u32),
    /// Without content to read, why. Links and folders say enough by what they are.
    readable: Result<(), Option<PreviewError>>,
}

impl About {
    fn new(browser: &Browser, position: usize) -> Option<Self> {
        let entry = browser.entry(position)?;
        let folder = browser.place_of(position)?;
        let path = browser.target_of(position)?.path()?.to_owned();
        let readable = if entry.is_folder() || entry.is_link() {
            Err(None)
        } else if entry.is_cloud_only() {
            Err(Some(PreviewError::OnlineOnly))
        } else {
            Ok(())
        };
        Some(Self {
            name: entry.display_name(),
            facts: facts(browser, &entry),
            symbol: symbol(&entry),
            path,
            raw_name: entry.name().to_vec(),
            icon: general_icon(&folder, &entry),
            folder,
            version: (entry.modified(), entry.size(), entry.attributes()),
            readable,
        })
    }
}

/// An icon inside a file is a picture like any other, so here it stays unread. The kind of file
/// has one too.
fn general_icon(folder: &Location, entry: &Entry<'_>) -> IconKey {
    let icon = icon_key(folder, entry);
    icon.general().unwrap_or(icon)
}

fn facts(browser: &Browser, entry: &Entry<'_>) -> String {
    let mut facts = vec![text::kind(entry)];
    facts.extend(text::mark(entry).map(str::to_owned));
    if !entry.is_folder() {
        facts.push(text::size(entry.size()));
    }
    facts.push(browser.date(entry.modified()));
    facts.retain(|fact| !fact.is_empty());
    facts.join(" · ")
}

pub(crate) enum Content {
    /// Not there yet. After a while that is said.
    Reading {
        is_slow: bool,
    },
    Text(Arc<Text>),
    Picture {
        image: Arc<RenderImage>,
        original: (u32, u32),
    },
    /// An icon, and why there is nothing else.
    Nothing(Option<PreviewError>),
}

pub(crate) struct Text {
    pub(crate) file: TextFile,
    /// The line that needs the most room, more or less.
    pub(crate) widest: usize,
}

impl Text {
    fn new(file: TextFile) -> Self {
        let lengths = file.lines.iter().map(|line| line.chars().count());
        let widest = lengths.enumerate().max_by_key(|&(_, length)| length);
        Self {
            widest: widest.map_or(0, |(ix, _)| ix),
            file,
        }
    }
}

/// The file that the keyboard is at in a list, on top of that list. The list keeps the
/// keyboard, and the preview follows it.
pub struct PreviewView {
    list: Entity<BrowserView>,
    /// Where the list was. Elsewhere, the preview is over.
    place: (EntityId, Location),
    /// How often the person had chosen something.
    picks: u64,
    pub(crate) about: About,
    pub(crate) content: Content,
    /// The file is not in the list any more.
    is_gone: bool,
    previews: Previews,
    /// The request whose answer counts.
    wanted: u64,
    /// The largest size for pictures, in pixels.
    within: (u32, u32),
    icons: IconLoader,
    pub(crate) icon: Option<Arc<RenderImage>>,
    icon_size: u32,
    pub(crate) scroll: UniformListScrollHandle,
    /// When the file before this one was opened.
    opened: Option<Instant>,
    /// Waits until the keyboard rests.
    resting: Task<()>,
    _patience: Task<()>,
    _receiving: [Task<()>; 2],
}

impl EventEmitter<Over> for PreviewView {}

fn place(browser: &Entity<Browser>, cx: &gpui::App) -> (EntityId, Location) {
    (browser.entity_id(), browser.read(cx).location().clone())
}

impl PreviewView {
    /// Shows what the keyboard is at in `list`, if it is at anything.
    pub fn open(
        list: &Entity<BrowserView>,
        services: &Services,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Option<Entity<Self>> {
        let browser = list.read(cx).browser.clone();
        let place = place(&browser, cx);
        let shown = browser.read(cx);
        let picks = shown.picks();
        let about = About::new(shown, shown.focused()?)?;
        let focus = list.read(cx).list_focus.clone();
        let scale = window.scale_factor();
        let most = |length: Pixels| (length.as_f32() * PART * scale) as u32;
        let size = window.viewport_size();
        let previews = Previews::new(Arc::clone(&services.previews));
        let icons = IconLoader::new(Arc::clone(&services.icons));
        Some(cx.new(|cx| {
            cx.observe(list, |this: &mut Self, _, cx| this.follow(cx))
                .detach();
            // Also called when another window comes to the front.
            cx.on_focus_out(&focus.clone(), window, move |_, _, window, cx| {
                if !focus.is_focused(window) {
                    cx.emit(Over);
                }
            })
            .detach();
            let ready = previews.ready.clone();
            let loaded = icons.loaded.clone();
            let receiving = [
                cx.spawn(async move |this, cx| {
                    while let Ok((number, preview)) = ready.recv().await {
                        let taken = this.update(cx, |this, cx| this.take(number, preview, cx));
                        if taken.is_err() {
                            return;
                        }
                    }
                }),
                cx.spawn(async move |this, cx| {
                    while let Ok((key, _, pixels)) = loaded.recv().await {
                        let taken = this.update(cx, |this, cx| {
                            if key == this.about.icon
                                && let Some(pixels) = pixels
                            {
                                let image = render_image(pixels.size, pixels.size, pixels.bgra);
                                forget(std::mem::replace(&mut this.icon, image), cx);
                                cx.notify();
                            }
                        });
                        if taken.is_err() {
                            return;
                        }
                    }
                }),
            ];
            let mut this = Self {
                list: list.clone(),
                place,
                picks,
                about,
                content: Content::Reading { is_slow: false },
                is_gone: false,
                previews,
                wanted: 0,
                within: (most(size.width), most(size.height)),
                icons,
                icon: None,
                icon_size: (LARGE_ICON * scale).round() as u32,
                scroll: UniformListScrollHandle::new(),
                opened: None,
                resting: Task::ready(()),
                _patience: Task::ready(()),
                _receiving: receiving,
            };
            this.load(cx);
            this
        }))
    }

    /// Ends the work and gives back the memory.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.previews.stop();
        self.set_content(Content::Nothing(None), cx);
        forget(self.icon.take(), cx);
    }

    /// The first line on screen.
    pub(crate) fn top(&self) -> usize {
        let offset = self.scroll.0.borrow().base_handle.offset().y;
        (-offset / px(LINE_HEIGHT)).round() as usize
    }

    /// Scrolls a text by what fits, less one line to keep the place.
    pub fn page(&mut self, is_down: bool, cx: &mut Context<Self>) {
        let Content::Text(text) = &self.content else {
            return;
        };
        let height = self.scroll.0.borrow().base_handle.bounds().size.height;
        let page = ((height / px(LINE_HEIGHT)) as usize)
            .saturating_sub(1)
            .max(1);
        let top = self.top();
        let to = if is_down {
            (top + page).min(text.file.lines.len().saturating_sub(1))
        } else {
            top.saturating_sub(page)
        };
        self.scroll.scroll_to_item_strict(to, ScrollStrategy::Top);
        cx.notify();
    }

    /// After something in the list changed.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let browser = self.list.read(cx).browser.clone();
        if place(&browser, cx) != self.place {
            cx.emit(Over);
            return;
        }
        let browser = browser.read(cx);
        let picks = browser.picks();
        let is_led = std::mem::replace(&mut self.picks, picks) != picks;
        let now = browser
            .focused()
            .and_then(|position| About::new(browser, position));
        match now {
            Some(now) if now.path == self.about.path => {
                let is_new = now.version != self.about.version || self.is_gone;
                self.is_gone = false;
                if is_new {
                    // What was there stays until the new content is.
                    self.about = now;
                    self.read(cx);
                }
            }
            Some(now) if is_led => {
                self.is_gone = false;
                self.about = now;
                self.load(cx);
            }
            None if is_led => cx.emit(Over),
            // Nobody went anywhere, so something happened to the file.
            _ if self.is_gone => {}
            _ => {
                let folder = self.about.folder.path();
                let is_there =
                    folder.is_some_and(|folder| browser.has(folder, &self.about.raw_name));
                if is_there {
                    // Only the filter hides it.
                    cx.emit(Over);
                    return;
                }
                self.is_gone = true;
                self.previews.stop();
                self.wanted = 0;
                self.set_content(Content::Nothing(Some(PreviewError::NotFound)), cx);
            }
        }
    }

    /// Shows another file from its beginning.
    fn load(&mut self, cx: &mut Context<Self>) {
        forget(self.icon.take(), cx);
        self.set_content(Content::Reading { is_slow: false }, cx);
        self.scroll = UniformListScrollHandle::new();
        let who = cx.entity_id().as_u64();
        let key = self.about.icon.clone();
        self.icons.want(who, vec![key], self.icon_size);
        self._patience = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            // Fails only when the preview is gone.
            let _ = this.update(cx, |this, cx| {
                if let Content::Reading { is_slow } = &mut this.content {
                    *is_slow = true;
                    cx.notify();
                }
            });
        });
        let now = cx.background_executor().now();
        let before = self.opened.replace(now);
        let is_passing = before.is_some_and(|before| now.duration_since(before) < PASSING);
        if is_passing && self.about.readable.is_ok() {
            self.previews.stop();
            self.wanted = 0;
            self.resting = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REST).await;
                // Fails only when the preview is gone.
                let _ = this.update(cx, Self::read);
            });
        } else {
            self.read(cx);
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.resting = Task::ready(());
        match self.about.readable {
            Ok(()) => {
                let path = self.about.path.clone();
                self.wanted = self.previews.show(path, self.within);
            }
            Err(reason) => {
                self.previews.stop();
                self.wanted = 0;
                self.set_content(Content::Nothing(reason), cx);
            }
        }
        cx.notify();
    }

    fn take(
        &mut self,
        number: u64,
        preview: Result<Preview, PreviewError>,
        cx: &mut Context<Self>,
    ) {
        if number != self.wanted {
            return;
        }
        let content = match preview {
            Ok(Preview::Text(file)) => Content::Text(Arc::new(Text::new(file))),
            Ok(Preview::Picture(picture)) => {
                match render_image(picture.width, picture.height, picture.bgra) {
                    Some(image) => Content::Picture {
                        image,
                        original: picture.original,
                    },
                    None => Content::Nothing(Some(PreviewError::Damaged)),
                }
            }
            Err(error) => Content::Nothing(Some(error)),
        };
        self.set_content(content, cx);
    }

    fn set_content(&mut self, content: Content, cx: &mut Context<Self>) {
        if let Content::Picture { image, .. } = std::mem::replace(&mut self.content, content) {
            forget(Some(image), cx);
        }
        cx.notify();
    }
}

/// Gives back the memory of the graphics card too.
fn forget(image: Option<Arc<RenderImage>>, cx: &mut Context<PreviewView>) {
    if let Some(image) = image {
        cx.drop_image(image, None);
    }
}
