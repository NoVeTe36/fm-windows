use std::collections::HashMap;
use std::sync::Arc;

use fm_engine::{IconKey, IconLoader, IconPixels, IconSource, LoadedIcon};
use gpui::{Context, EntityId, RenderImage, Task};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

/// Icons inside files that stay in memory. More than two lists can show at once.
const OWN_ICONS: usize = 256;

/// Icons for kinds of files that stay in memory. Folders with this many kinds do not exist
/// by accident.
const KINDS: usize = 512;

/// The icons for all lists of the window.
pub struct IconCache {
    loader: IconLoader,
    images: HashMap<IconKey, Cached>,
    /// All images have this size. It changes with the scale of the screen.
    size: u32,
    /// Counts up with every list drawn.
    clock: u64,
    _receiving: Task<()>,
}

struct Cached {
    /// Nothing when there is no such icon.
    image: Option<Arc<RenderImage>>,
    last_shown: u64,
}

impl IconCache {
    pub fn new(source: Arc<dyn IconSource>, cx: &mut Context<Self>) -> Self {
        let loader = IconLoader::new(source);
        let loaded = loader.loaded.clone();
        let receiving = cx.spawn(async move |this, cx| {
            while let Ok(first) = loaded.recv().await {
                let mut icons = vec![first];
                while let Ok(icon) = loaded.try_recv() {
                    icons.push(icon);
                }
                if this.update(cx, |this, cx| this.take(icons, cx)).is_err() {
                    return;
                }
            }
        });
        Self {
            loader,
            images: HashMap::new(),
            size: 0,
            clock: 0,
            _receiving: receiving,
        }
    }

    /// The image for a key, or for its kind as long as there is no other.
    pub fn find(&self, key: &IconKey) -> Option<Arc<RenderImage>> {
        let image = |key: &IconKey| self.images.get(key)?.image.clone();
        image(key).or_else(|| image(&key.general()?))
    }

    /// Notes which icons list `who` shows now, and loads those that are missing.
    pub fn show(&mut self, who: EntityId, keys: &[IconKey], size: u32, cx: &mut Context<Self>) {
        if size != self.size {
            self.size = size;
            let old = std::mem::take(&mut self.images);
            forget(old.into_values(), cx);
        }
        self.clock += 1;
        let mut missing = Vec::new();
        for key in keys {
            // The general one first: it is there at once and stands in for the other.
            for key in key.general().iter().chain([key]) {
                match self.images.get_mut(key) {
                    Some(cached) => cached.last_shown = self.clock,
                    None if missing.contains(key) => {}
                    None => missing.push(key.clone()),
                }
            }
        }
        self.loader.want(who.as_u64(), missing, size);
    }

    /// List `who` is out of sight.
    pub fn leave(&self, who: EntityId) {
        self.loader.want(who.as_u64(), Vec::new(), self.size);
    }

    fn take(&mut self, icons: Vec<LoadedIcon>, cx: &mut Context<Self>) {
        for (key, size, pixels) in icons {
            self.loader.took(&key, size);
            if size == self.size {
                let cached = Cached {
                    image: pixels.and_then(image),
                    last_shown: self.clock,
                };
                let before = self.images.insert(key, cached);
                forget(before, cx);
            }
        }
        for (own, limit) in [(true, OWN_ICONS), (false, KINDS)] {
            self.shrink(own, limit, cx);
        }
        cx.notify();
    }

    /// Lets go of the icons not shown for longest.
    fn shrink(&mut self, own: bool, limit: usize, cx: &mut Context<Self>) {
        let of_this_sort = |key: &IconKey| matches!(key, IconKey::Own { .. }) == own;
        let count = self.images.keys().filter(|key| of_this_sort(key)).count();
        let Some(surplus) = count.checked_sub(limit).filter(|surplus| *surplus > 0) else {
            return;
        };
        let mut ages: Vec<_> = self
            .images
            .iter()
            .filter(|(key, _)| of_this_sort(key))
            .map(|(key, cached)| (cached.last_shown, key.clone()))
            .collect();
        // A whole page has the same age, so there is no age that parts old from new.
        ages.sort_unstable_by_key(|(last_shown, _)| *last_shown);
        ages.truncate(surplus);
        let old: Vec<_> = ages
            .iter()
            .filter_map(|(_, key)| self.images.remove(key))
            .collect();
        forget(old, cx);
    }
}

/// Gives back the memory of the graphics card too.
fn forget(old: impl IntoIterator<Item = Cached>, cx: &mut Context<IconCache>) {
    for image in old.into_iter().filter_map(|cached| cached.image) {
        cx.drop_image(image, None);
    }
}

fn image(pixels: IconPixels) -> Option<Arc<RenderImage>> {
    render_image(pixels.size, pixels.size, pixels.bgra)
}

/// An image from rows of blue, green, red and opacity.
pub(crate) fn render_image(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    // GPUI wants blue first, whatever the type is called.
    let buffer = RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(SmallVec::from_const([
        Frame::new(buffer),
    ]))))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use fm_testkit::FakeIcons;
    use gpui::{AppContext, Entity, TestAppContext};

    use super::*;

    fn own(ix: usize) -> IconKey {
        IconKey::Own {
            path: PathBuf::from(format!(r"C:\{ix}.exe")),
            modified: 0,
            size: 0,
        }
    }

    fn setup(cx: &mut TestAppContext) -> (Arc<FakeIcons>, Entity<IconCache>) {
        cx.executor().allow_parking();
        let source = Arc::new(FakeIcons::default());
        let cache = cx.new(|cx| IconCache::new(source.clone(), cx));
        (source, cache)
    }

    /// Shows these icons and waits until all are there.
    fn show(cache: &Entity<IconCache>, keys: &[IconKey], size: u32, cx: &mut TestAppContext) {
        let who = cache.entity_id();
        let start = Instant::now();
        loop {
            cache.update(cx, |cache, cx| cache.show(who, keys, size, cx));
            cx.run_until_parked();
            if cache.read_with(cx, |cache, _| {
                keys.iter().all(|key| cache.images.contains_key(key))
            }) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "no icons");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[gpui::test]
    fn old_icons_of_files_make_room_for_new_ones(cx: &mut TestAppContext) {
        let (_, cache) = setup(cx);
        let keys: Vec<_> = (0..300).map(own).collect();
        for page in keys.chunks(50) {
            show(&cache, page, 16, cx);
            // The first page stays in use.
            show(&cache, &keys[..50], 16, cx);
        }
        cache.read_with(cx, |cache, _| {
            let kept = |range: std::ops::Range<usize>| {
                let keys = keys[range].iter();
                keys.filter(|key| cache.images.contains_key(key)).count()
            };
            assert!(kept(0..300) <= OWN_ICONS);
            assert_eq!(kept(0..50), 50);
            assert_eq!(kept(250..300), 50);
            assert!(kept(50..100) < 50);
        });
    }

    #[gpui::test]
    fn another_scale_needs_other_icons(cx: &mut TestAppContext) {
        let (source, cache) = setup(cx);
        show(&cache, &[IconKey::Folder], 16, cx);
        show(&cache, &[IconKey::Folder], 16, cx);
        assert_eq!(source.asked().len(), 1);
        show(&cache, &[IconKey::Folder], 24, cx);
        assert_eq!(source.asked().len(), 2);
        let image = cache.read_with(cx, |cache, _| cache.find(&IconKey::Folder));
        assert_eq!(image.unwrap().size(0).width.0, 24);
    }

    #[gpui::test]
    fn the_kind_stands_in_for_an_icon_that_is_not_there(cx: &mut TestAppContext) {
        let (_, cache) = setup(cx);
        let kind = own(1).general().unwrap();
        show(&cache, &[kind], 16, cx);
        assert!(cache.read_with(cx, |cache, _| cache.find(&own(1)).is_some()));
        assert!(cache.read_with(cx, |cache, _| cache.find(&IconKey::Folder).is_none()));
    }
}
