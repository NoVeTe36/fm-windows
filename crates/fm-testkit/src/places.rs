use std::collections::HashMap;
use std::sync::Mutex;

use fm_core::Location;
use fm_engine::{IconKey, Place, PlaceGroup, PlaceSource};

use crate::{Gate, folder};

#[derive(Clone, Debug, Default)]
struct Content {
    early: Option<Vec<Place>>,
    places: Vec<Place>,
    gate: Option<Gate>,
}

/// Made-up places for the side of the window.
#[derive(Debug, Default)]
pub struct FakePlaces {
    groups: Mutex<HashMap<usize, Content>>,
    reads: Mutex<Vec<PlaceGroup>>,
}

impl FakePlaces {
    /// Puts places with these names and paths into a group.
    pub fn set(&self, group: PlaceGroup, places: &[(&str, &str)]) {
        self.put(group, None, places, None);
    }

    /// Reading this group waits at `gate`.
    pub fn set_behind(&self, group: PlaceGroup, places: &[(&str, &str)], gate: &Gate) {
        self.put(group, None, places, Some(gate));
    }

    /// Reading this group waits at `gate`, and hands over `early` before that.
    pub fn set_early(
        &self,
        group: PlaceGroup,
        early: &[(&str, &str)],
        places: &[(&str, &str)],
        gate: &Gate,
    ) {
        self.put(group, Some(early), places, Some(gate));
    }

    fn put(
        &self,
        group: PlaceGroup,
        early: Option<&[(&str, &str)]>,
        places: &[(&str, &str)],
        gate: Option<&Gate>,
    ) {
        let all = |places: &[(&str, &str)]| {
            let places = places.iter().map(|&(name, path)| place(name, folder(path)));
            places.collect()
        };
        let content = Content {
            early: early.map(all),
            places: all(places),
            gate: gate.cloned(),
        };
        self.groups.lock().unwrap().insert(group as usize, content);
    }

    /// Every group read so far.
    pub fn reads(&self) -> Vec<PlaceGroup> {
        self.reads.lock().unwrap().clone()
    }
}

fn place(name: &str, at: Location) -> Place {
    Place {
        name: name.to_owned(),
        at,
        icon: IconKey::Folder,
    }
}

impl PlaceSource for FakePlaces {
    fn places(&self, group: PlaceGroup, early: &mut dyn FnMut(&[Place])) -> Vec<Place> {
        self.reads.lock().unwrap().push(group);
        let content = self.groups.lock().unwrap().get(&(group as usize)).cloned();
        let content = content.unwrap_or_default();
        if let Some(places) = content.early {
            early(&places);
        }
        if let Some(gate) = content.gate {
            gate.pass();
        }
        content.places
    }
}
