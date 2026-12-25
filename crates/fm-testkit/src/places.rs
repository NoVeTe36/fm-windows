use std::collections::HashMap;
use std::sync::Mutex;

use fm_core::Location;
use fm_engine::{IconKey, Place, PlaceGroup, PlaceSource};

use crate::{Gate, folder};

type Content = (Vec<Place>, Option<Gate>);

/// Made-up places for the side of the window.
#[derive(Debug, Default)]
pub struct FakePlaces {
    groups: Mutex<HashMap<usize, Content>>,
    reads: Mutex<Vec<PlaceGroup>>,
}

impl FakePlaces {
    /// Puts places with these names and paths into a group.
    pub fn set(&self, group: PlaceGroup, places: &[(&str, &str)]) {
        self.put(group, places, None);
    }

    /// Reading this group waits at `gate`.
    pub fn set_behind(&self, group: PlaceGroup, places: &[(&str, &str)], gate: &Gate) {
        self.put(group, places, Some(gate.clone()));
    }

    fn put(&self, group: PlaceGroup, places: &[(&str, &str)], gate: Option<Gate>) {
        let places = places.iter().map(|&(name, path)| place(name, folder(path)));
        let content = (places.collect(), gate);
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
    fn places(&self, group: PlaceGroup) -> Vec<Place> {
        self.reads.lock().unwrap().push(group);
        let content = self.groups.lock().unwrap().get(&(group as usize)).cloned();
        let (places, gate) = content.unwrap_or_default();
        if let Some(gate) = gate {
            gate.pass();
        }
        places
    }
}
