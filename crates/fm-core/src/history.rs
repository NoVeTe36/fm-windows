use crate::Location;

/// A visited location and what was selected there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub location: Location,
    pub selected: Option<Vec<u16>>,
}

/// The places one list has shown, as in a web browser.
#[derive(Clone, Debug)]
pub struct History {
    before: Vec<Place>,
    current: Place,
    /// Nearest last, so both ways are a pop and a push.
    after: Vec<Place>,
}

impl History {
    pub fn new(start: Location) -> Self {
        Self {
            before: Vec::new(),
            current: Place {
                location: start,
                selected: None,
            },
            after: Vec::new(),
        }
    }

    pub fn current(&self) -> &Place {
        &self.current
    }

    /// Remembers what is selected in the current place.
    pub fn select(&mut self, name: Option<Vec<u16>>) {
        self.current.selected = name;
    }

    /// Moves to a new place and forgets the way forward.
    ///
    /// Visiting the current place again, as a refresh does, changes nothing.
    pub fn visit(&mut self, location: Location) {
        if location == self.current.location {
            return;
        }
        let place = Place {
            location,
            selected: None,
        };
        self.before
            .push(std::mem::replace(&mut self.current, place));
        self.after.clear();
    }

    /// Puts `location` where the current place was, for a place that turned out not to exist.
    pub fn replace(&mut self, location: Location) {
        self.current = Place {
            location,
            selected: None,
        };
    }

    /// Moves one place back, or returns `None` at the start.
    pub fn back(&mut self) -> Option<&Place> {
        let place = self.before.pop()?;
        self.after.push(std::mem::replace(&mut self.current, place));
        Some(&self.current)
    }

    /// Moves one place forward, or returns `None` at the end.
    pub fn forward(&mut self) -> Option<&Place> {
        let place = self.after.pop()?;
        self.before
            .push(std::mem::replace(&mut self.current, place));
        Some(&self.current)
    }

    pub fn can_go_back(&self) -> bool {
        !self.before.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.after.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn at(name: &str) -> Location {
        Location::Folder(PathBuf::from(format!(r"C:\{name}")))
    }

    #[test]
    fn a_new_visit_drops_the_way_forward() {
        let mut history = History::new(at("a"));
        history.visit(at("b"));
        history.visit(at("c"));

        assert_eq!(history.back().unwrap().location, at("b"));
        assert_eq!(history.back().unwrap().location, at("a"));
        assert!(history.back().is_none());
        history.visit(at("d"));

        assert!(history.forward().is_none());
        assert_eq!(history.current().location, at("d"));
        assert_eq!(history.back().unwrap().location, at("a"));
        assert_eq!(history.forward().unwrap().location, at("d"));
    }

    #[test]
    fn going_back_returns_the_selected_name() {
        let mut history = History::new(at("a"));
        history.select(Some(vec![1, 2]));
        history.visit(at("b"));
        assert_eq!(history.current().selected, None);

        assert_eq!(history.back().unwrap().selected, Some(vec![1, 2]));
    }

    #[test]
    fn a_replaced_place_is_not_returned_to() {
        let mut history = History::new(at("a"));
        history.visit(at("gone"));
        history.select(Some(vec![1]));
        history.replace(at("b"));

        assert_eq!(history.current().location, at("b"));
        assert_eq!(history.current().selected, None);
        assert_eq!(history.back().unwrap().location, at("a"));
        assert_eq!(history.forward().unwrap().location, at("b"));
    }

    #[test]
    fn visiting_the_current_place_again_adds_nothing() {
        let mut history = History::new(at("a"));
        history.select(Some(vec![1]));
        history.visit(at("a"));

        assert_eq!(history.current().selected, Some(vec![1]));
        assert!(!history.can_go_back());
        assert!(!history.can_go_forward());
    }
}
