use std::collections::BTreeSet;

/// How one more row joins what is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// This row and nothing else, as with a click.
    Only,
    /// This row joins or leaves, as with Ctrl and a click.
    Toggle,
    /// Everything from the last row picked on its own up to this one, as with Shift.
    Extend,
    /// The keyboard goes there and the chosen rows stay as they are.
    Visit,
}

/// The rows a person has chosen in a list, by position, and the one the keyboard is at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    chosen: BTreeSet<usize>,
    focus: Option<usize>,
    /// Where a range starts.
    anchor: Option<usize>,
}

impl Selection {
    /// Everything in a list of `len` rows. The keyboard stays where it is.
    pub fn choose_all(&mut self, len: usize) {
        self.chosen = (0..len).collect();
    }

    /// Adds rows that came by themselves. The keyboard goes to the first of them if it is
    /// nowhere yet.
    pub fn add(&mut self, positions: &[usize]) {
        self.chosen.extend(positions);
        if self.focus.is_none() {
            self.focus = positions.first().copied();
            self.anchor = self.focus;
        }
    }

    pub fn pick(&mut self, position: usize, how: Pick) {
        match how {
            Pick::Only => self.chosen = BTreeSet::from([position]),
            Pick::Toggle => {
                if !self.chosen.remove(&position) {
                    self.chosen.insert(position);
                }
            }
            Pick::Extend => {
                let anchor = *self.anchor.get_or_insert(position);
                self.chosen = (anchor.min(position)..=anchor.max(position)).collect();
            }
            Pick::Visit => {}
        }
        if how != Pick::Extend {
            self.anchor = Some(position);
        }
        self.focus = Some(position);
    }

    /// The row the keyboard is at, chosen or not.
    pub fn focus(&self) -> Option<usize> {
        self.focus
    }

    pub fn contains(&self, position: usize) -> bool {
        self.chosen.contains(&position)
    }

    /// Whether the row the keyboard is at is chosen, and no other.
    pub fn is_only_focus(&self) -> bool {
        self.chosen.len() == 1 && self.focus.is_some_and(|focus| self.contains(focus))
    }

    pub fn len(&self) -> usize {
        self.chosen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chosen.is_empty()
    }

    /// The chosen rows from top to bottom.
    pub fn positions(&self) -> impl Iterator<Item = usize> {
        self.chosen.iter().copied()
    }

    /// The same rows after the list has changed. `to` gives the new position of an old one,
    /// or nothing for a row that is no longer shown.
    #[must_use]
    pub fn moved(&self, to: impl Fn(usize) -> Option<usize>) -> Self {
        Self {
            chosen: self.positions().filter_map(&to).collect(),
            focus: self.focus.and_then(&to),
            anchor: self.anchor.and_then(&to),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chosen(selection: &Selection) -> Vec<usize> {
        selection.positions().collect()
    }

    #[test]
    fn extend_starts_at_the_last_plain_pick() {
        let mut selection = Selection::default();
        selection.pick(3, Pick::Only);
        selection.pick(6, Pick::Extend);
        assert_eq!(chosen(&selection), [3, 4, 5, 6]);
        selection.pick(1, Pick::Extend);
        assert_eq!(chosen(&selection), [1, 2, 3]);
        assert_eq!(selection.focus(), Some(1));
    }

    #[test]
    fn toggle_keeps_the_others() {
        let mut selection = Selection::default();
        selection.pick(2, Pick::Only);
        selection.pick(5, Pick::Toggle);
        selection.pick(7, Pick::Toggle);
        selection.pick(5, Pick::Toggle);
        assert_eq!(chosen(&selection), [2, 7]);
        // The keyboard is at the row that just left.
        assert_eq!(selection.focus(), Some(5));
        assert!(!selection.contains(5));
        selection.pick(6, Pick::Extend);
        assert_eq!(chosen(&selection), [5, 6]);
    }

    #[test]
    fn a_visit_chooses_nothing() {
        let mut selection = Selection::default();
        selection.pick(2, Pick::Only);
        assert!(selection.is_only_focus());
        selection.pick(4, Pick::Visit);
        assert_eq!(chosen(&selection), [2]);
        assert_eq!(selection.focus(), Some(4));
        assert!(!selection.is_only_focus());
    }

    #[test]
    fn rows_that_are_gone_are_no_longer_chosen() {
        let mut selection = Selection::default();
        selection.pick(1, Pick::Only);
        selection.pick(3, Pick::Extend);
        // Row 2 is gone, and a new one came in at the top.
        let moved = selection.moved(|position| match position {
            2 => None,
            3 => Some(3),
            other => Some(other + 1),
        });
        assert_eq!(chosen(&moved), [2, 3]);
        assert_eq!(moved.focus(), Some(3));
    }

    #[test]
    fn everything_can_be_chosen_without_moving_the_keyboard() {
        let mut selection = Selection::default();
        selection.pick(2, Pick::Only);
        selection.choose_all(100_000);
        assert_eq!(selection.len(), 100_000);
        assert_eq!(selection.focus(), Some(2));
    }

    #[test]
    fn rows_that_came_by_themselves_leave_the_keyboard_alone() {
        let mut selection = Selection::default();
        selection.add(&[3, 5]);
        assert_eq!(chosen(&selection), [3, 5]);
        assert_eq!(selection.focus(), Some(3));
        selection.add(&[1]);
        assert_eq!(chosen(&selection), [1, 3, 5]);
        assert_eq!(selection.focus(), Some(3));
        selection.pick(6, Pick::Extend);
        assert_eq!(chosen(&selection), [3, 4, 5, 6]);
    }
}
