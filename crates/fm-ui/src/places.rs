//! The places that Explorer shows at its side: what they are called, and which is nearest.

use std::path::{Component, Path};
use std::sync::Arc;

use fm_core::Location;
use fm_engine::{Following, IconKey, Place, PlaceGroup, PlaceReader, PlaceSource, Signal, Watcher};
use gpui::{Context, SharedString, Task};

use crate::text;

/// The places for the whole window.
pub struct Places {
    reader: PlaceReader,
    groups: [Vec<Known>; PlaceGroup::ALL.len()],
    _receiving: Task<()>,
    /// Drives come and go while the window is in front.
    _drives: (Following, Task<()>),
}

struct Known {
    place: Place,
    parts: Vec<String>,
}

impl Places {
    pub fn new(source: Arc<dyn PlaceSource>, watcher: &Watcher, cx: &mut Context<Self>) -> Self {
        let reader = PlaceReader::new(source);
        let read = reader.read.clone();
        let receiving = cx.spawn(async move |this, cx| {
            while let Ok((group, places)) = read.recv().await {
                if this
                    .update(cx, |this, cx| this.take(group, places, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        let drives = watcher.follow(Location::Drives);
        let signals = drives.signals.clone();
        let listening = cx.spawn(async move |this, cx| {
            while let Ok(signal) = signals.recv().await {
                if signal == Signal::Changed && this.update(cx, |this, _| this.refresh()).is_err() {
                    return;
                }
            }
        });
        reader.refresh();
        Self {
            reader,
            groups: std::array::from_fn(|_| Vec::new()),
            _receiving: receiving,
            _drives: (drives, listening),
        }
    }

    /// Reads all places again. The old ones stay until then.
    pub fn refresh(&self) {
        self.reader.refresh();
    }

    fn take(&mut self, group: PlaceGroup, places: Vec<Place>, cx: &mut Context<Self>) {
        let known = &mut self.groups[ix(group)];
        if known.iter().map(|known| &known.place).eq(&places) {
            return;
        }
        *known = places
            .into_iter()
            .map(|place| Known {
                parts: parts(&place.at),
                place,
            })
            .collect();
        cx.notify();
    }

    pub fn group(&self, group: PlaceGroup) -> impl Iterator<Item = &Place> {
        self.groups[ix(group)].iter().map(|known| &known.place)
    }

    /// The place at `at` or closest above it, by its group and its number there. The first
    /// one of several.
    pub fn nearest(&self, at: &Location) -> Option<(PlaceGroup, usize)> {
        let wanted = parts(at);
        let mut found: Option<(usize, (PlaceGroup, usize))> = None;
        for group in PlaceGroup::ALL {
            for (number, known) in self.groups[ix(group)].iter().enumerate() {
                let depth = known.parts.len();
                if depth > 0
                    && wanted.starts_with(&known.parts)
                    && found.is_none_or(|(deepest, _)| depth > deepest)
                {
                    found = Some((depth, (group, number)));
                }
            }
        }
        found.map(|(_, place)| place)
    }

    /// The place that is exactly here. Drives and shares come before what is pinned, since
    /// only those have a name of their own.
    fn exactly(&self, at: &Location) -> Option<&Place> {
        let wanted = parts(at);
        let groups = PlaceGroup::ALL.into_iter().rev();
        groups
            .flat_map(|group| &self.groups[ix(group)])
            .find(|known| !wanted.is_empty() && known.parts == wanted)
            .map(|known| &known.place)
    }

    /// What a location is called: a folder by its own name, a drive or a share the way
    /// Windows shows it.
    pub fn name(&self, at: &Location) -> SharedString {
        let Some(path) = at.path() else {
            return text::DRIVES.into();
        };
        if let Some(name) = path.file_name() {
            return name.to_string_lossy().into_owned().into();
        }
        match self.exactly(at) {
            Some(place) => place.name.clone().into(),
            None => root_name(path).into(),
        }
    }

    /// The name of a drive or a share, when Windows said one.
    pub fn given_name(&self, at: &Location) -> Option<&str> {
        Some(&self.exactly(at)?.name)
    }

    /// The icon of a location, as far as that is known without a look at it.
    pub fn icon(&self, at: &Location) -> IconKey {
        match self.exactly(at) {
            Some(place) => place.icon.clone(),
            None if *at == Location::Drives => IconKey::Computer,
            None => IconKey::Folder,
        }
    }
}

fn ix(group: PlaceGroup) -> usize {
    match group {
        PlaceGroup::Pinned => 0,
        PlaceGroup::Drives => 1,
        PlaceGroup::Network => 2,
        PlaceGroup::Linux => 3,
    }
}

/// What a drive or a share is called when Windows did not say.
fn root_name(path: &Path) -> String {
    let whole = path.display().to_string();
    let root = whole.trim_end_matches('\\');
    let mut parts = root.trim_start_matches('\\').splitn(2, '\\');
    match (root.starts_with(r"\\"), parts.next(), parts.next()) {
        (true, Some(server), Some(share)) if is_wsl(server) => share.to_owned(),
        (true, Some(server), Some(share)) if server != "?" => format!(r"{share} (\\{server})"),
        _ => root.to_owned(),
    }
}

fn is_wsl(server: &str) -> bool {
    ["wsl.localhost", "wsl$"]
        .iter()
        .any(|wsl| server.eq_ignore_ascii_case(wsl))
}

/// The parts of a path in a form in which equal ones are the same place to Windows.
fn parts(at: &Location) -> Vec<String> {
    let components = at.path().into_iter().flat_map(Path::components);
    components
        .filter(|component| *component != Component::RootDir)
        .map(|component| {
            let part = component.as_os_str().to_string_lossy().to_lowercase();
            match part.strip_prefix(r"\\wsl$\") {
                Some(system) => format!(r"\\wsl.localhost\{system}"),
                None => part,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use fm_testkit::{FakePlaces, FakeWatch, folder};
    use gpui::{AppContext, Entity, TestAppContext};

    use super::*;

    fn places(source: &Arc<FakePlaces>, cx: &mut TestAppContext) -> Entity<Places> {
        cx.executor().allow_parking();
        let watcher = Watcher::new(Arc::new(FakeWatch::default()));
        let places = cx.new(|cx| Places::new(source.clone(), &watcher, cx));
        let start = Instant::now();
        while places.read_with(cx, |places, _| places.groups.iter().any(Vec::is_empty)) {
            cx.run_until_parked();
            assert!(start.elapsed() < Duration::from_secs(5), "no places");
            std::thread::sleep(Duration::from_millis(1));
        }
        places
    }

    fn source() -> Arc<FakePlaces> {
        let source = Arc::new(FakePlaces::default());
        source.set(
            PlaceGroup::Pinned,
            &[("Bàn làm việc", r"C:\Users\me\Desktop"), ("ổ", r"D:\")],
        );
        source.set(
            PlaceGroup::Drives,
            &[("Windows (C:)", r"C:\"), ("D_WINDOWS (D:)", r"D:\")],
        );
        source.set(PlaceGroup::Network, &[(r"docs (\\nas)", r"\\nas\docs\")]);
        source.set(
            PlaceGroup::Linux,
            &[("Ubuntu-24.04", r"\\wsl.localhost\Ubuntu-24.04\")],
        );
        source
    }

    #[gpui::test]
    fn the_nearest_place_is_the_deepest_above(cx: &mut TestAppContext) {
        let places = places(&source(), cx);
        places.read_with(cx, |places, _| {
            for (at, nearest) in [
                (r"C:\Users\me\Desktop", Some((PlaceGroup::Pinned, 0))),
                (r"c:\users\ME\desktop\ảnh", Some((PlaceGroup::Pinned, 0))),
                (r"C:\Users\me\Desktop2", Some((PlaceGroup::Drives, 0))),
                (r"C:\Users", Some((PlaceGroup::Drives, 0))),
                // Of two, the one further up.
                (r"D:\Code", Some((PlaceGroup::Pinned, 1))),
                (r"\\NAS\docs\a", Some((PlaceGroup::Network, 0))),
                (r"\\nas\other", None),
                (r"\\wsl$\Ubuntu-24.04\home", Some((PlaceGroup::Linux, 0))),
                (r"E:\", None),
            ] {
                assert_eq!(places.nearest(&folder(at)), nearest, "{at}");
            }
            assert_eq!(places.nearest(&Location::Drives), None);
        });
    }

    #[gpui::test]
    fn names_are_those_that_windows_shows(cx: &mut TestAppContext) {
        let places = places(&source(), cx);
        places.read_with(cx, |places, _| {
            for (at, name) in [
                (r"C:\Users\me\Desktop", "Desktop"),
                (r"D:\", "D_WINDOWS (D:)"),
                (r"E:\", "E:"),
                (r"\\nas\docs\", r"docs (\\nas)"),
                (r"\\nas\other\", r"other (\\nas)"),
                (r"\\wsl$\Debian\", "Debian"),
                (r"\\?\C:\", r"\\?\C:"),
            ] {
                assert_eq!(places.name(&folder(at)), name, "{at}");
            }
            assert_eq!(places.name(&Location::Drives), text::DRIVES);
        });
    }
}
