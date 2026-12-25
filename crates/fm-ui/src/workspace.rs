//! Which tabs there are and what fits into a pane, without anything about drawing.

/// Tabs in the order shown, of which exactly one is active. There is always at least one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tabs<T> {
    tabs: Vec<T>,
    active: usize,
}

impl<T> Tabs<T> {
    pub fn new(first: T) -> Self {
        Self {
            tabs: vec![first],
            active: 0,
        }
    }

    pub fn active(&self) -> &T {
        &self.tabs[self.active]
    }

    pub fn active_ix(&self) -> usize {
        self.active
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.tabs.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.tabs.iter_mut()
    }

    /// Adds a tab right behind the active one and makes it the active one.
    pub fn open(&mut self, tab: T) {
        self.active += 1;
        self.tabs.insert(self.active, tab);
    }

    /// Takes a tab away. After the active one comes its right neighbor, or else the left.
    ///
    /// The last tab stays, and so does everything when there is no such tab.
    pub fn close(&mut self, ix: usize) -> Option<T> {
        if self.tabs.len() == 1 || ix >= self.tabs.len() {
            return None;
        }
        let closed = self.tabs.remove(ix);
        if ix < self.active || self.active == self.tabs.len() {
            self.active -= 1;
        }
        Some(closed)
    }

    /// Does nothing when there is no such tab.
    pub fn select(&mut self, ix: usize) {
        if ix < self.tabs.len() {
            self.active = ix;
        }
    }

    /// Goes to the next or the previous tab, and around at the ends.
    pub fn cycle(&mut self, forward: bool) {
        let step = if forward { 1 } else { self.tabs.len() - 1 };
        self.active = (self.active + step) % self.tabs.len();
    }
}

/// The columns that have room beside the name. The size always has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Columns {
    pub modified: bool,
    pub kind: bool,
}

/// What fits into a list of this width.
pub fn columns(width: f32) -> Columns {
    Columns {
        modified: width >= 400.0,
        kind: width >= 520.0,
    }
}

/// No pane gets narrower than this: the buttons, a path and a filter still fit.
const NARROWEST_PANE: f32 = 310.0;

/// Whether the list of places leaves room enough for two panes beside it.
pub fn has_room_for_places(width: f32, places: f32) -> bool {
    width >= places + 2.0 * NARROWEST_PANE
}

/// Narrower than this, a preview shows nothing that is of use.
const NARROWEST_PREVIEW: f32 = 220.0;
pub const WIDEST_PREVIEW: f32 = 600.0;

/// How wide the preview beside `panes` lists is, which have `width` together with it. Nothing
/// when the lists need the room.
pub fn preview_width(wanted: f32, width: f32, panes: usize) -> f32 {
    let room = width - panes as f32 * NARROWEST_PANE;
    if room < NARROWEST_PREVIEW {
        return 0.0;
    }
    wanted.clamp(NARROWEST_PREVIEW, room.min(WIDEST_PREVIEW))
}

/// The part of the window for the first pane, brought back to what is allowed.
pub fn split(wanted: f32, width: f32) -> f32 {
    let least = (NARROWEST_PANE / width).clamp(0.25, 0.5);
    wanted.clamp(least, 1.0 - least)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(names: &str, active: usize) -> Tabs<char> {
        Tabs {
            tabs: names.chars().collect(),
            active,
        }
    }

    #[test]
    fn a_new_tab_comes_behind_the_active_one() {
        let mut open = tabs("abc", 1);
        open.open('x');
        assert_eq!(open, tabs("abxc", 2));
        assert_eq!(*open.active(), 'x');
    }

    #[test]
    fn closing_keeps_the_active_tab_or_goes_to_its_neighbor() {
        for (active, close, left, now) in [
            (1, 1, "acd", 1),
            (3, 3, "abc", 2),
            (2, 0, "bcd", 1),
            (1, 3, "abc", 1),
            (0, 0, "bcd", 0),
        ] {
            let mut open = tabs("abcd", active);
            assert!(open.close(close).is_some());
            assert_eq!(open, tabs(left, now), "{active} {close}");
        }
    }

    #[test]
    fn the_last_tab_cannot_be_closed() {
        let mut open = tabs("a", 0);
        assert_eq!(open.close(0), None);
        assert_eq!(open, tabs("a", 0));
        assert_eq!(tabs("ab", 0).close(2), None);
    }

    #[test]
    fn selecting_and_cycling() {
        let mut open = tabs("abc", 0);
        open.select(5);
        assert_eq!(open.active_ix(), 0);
        open.select(2);
        assert_eq!(open.active_ix(), 2);
        open.cycle(true);
        assert_eq!(open.active_ix(), 0);
        open.cycle(false);
        assert_eq!(open.active_ix(), 2);
        let mut single = tabs("a", 0);
        single.cycle(true);
        single.cycle(false);
        assert_eq!(single.active_ix(), 0);
    }

    #[test]
    fn narrow_lists_lose_columns() {
        let columns = |width| {
            let columns = columns(width);
            (columns.modified, columns.kind)
        };
        assert_eq!(columns(520.0), (true, true));
        assert_eq!(columns(519.0), (true, false));
        assert_eq!(columns(400.0), (true, false));
        assert_eq!(columns(399.0), (false, false));
    }

    #[test]
    fn a_narrow_window_has_no_places() {
        assert!(has_room_for_places(1000.0, 210.0));
        assert!(has_room_for_places(830.0, 210.0));
        assert!(!has_room_for_places(829.0, 210.0));
    }

    #[test]
    fn the_preview_leaves_room_for_the_lists() {
        assert_eq!(preview_width(290.0, 790.0, 1), 290.0);
        assert_eq!(preview_width(50.0, 790.0, 1), NARROWEST_PREVIEW);
        assert_eq!(preview_width(5000.0, 790.0, 1), 480.0);
        assert_eq!(preview_width(5000.0, 3000.0, 1), WIDEST_PREVIEW);
        assert_eq!(preview_width(290.0, 529.0, 1), 0.0);
        assert_eq!(preview_width(290.0, 530.0, 1), 220.0);
        assert_eq!(preview_width(290.0, 790.0, 2), 0.0);
        assert_eq!(preview_width(290.0, 1000.0, 2), 290.0);
    }

    #[test]
    fn a_pane_never_gets_too_narrow() {
        assert_eq!(split(0.5, 2000.0), 0.5);
        assert_eq!(split(0.0, 2000.0), 0.25);
        assert_eq!(split(1.0, 2000.0), 0.75);
        assert_eq!(split(0.0, 560.0), 0.5);
        assert_eq!(split(0.0, 1.0), 0.5);
        assert!((split(0.0, 640.0) * 640.0 - 310.0).abs() < 0.01);
    }
}
