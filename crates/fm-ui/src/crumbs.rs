//! The address as parts that lead to each folder above.

use fm_core::Location;
use gpui::SharedString;

use crate::places::Places;

/// One part of an address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    pub name: SharedString,
    pub at: Location,
}

/// From this PC down to `at`.
pub fn crumbs(at: &Location, places: &Places) -> Vec<Crumb> {
    let up = std::iter::successors(Some(at.clone()), Location::parent);
    let mut crumbs: Vec<_> = up
        .map(|at| Crumb {
            name: places.name(&at),
            at,
        })
        .collect();
    crumbs.reverse();
    crumbs
}

/// The first of the parts that are shown: as many from the end as fit into `room`, and the
/// last one always. If some are left out, a button that needs `more` stands for them.
pub fn first_shown(widths: &[f32], room: f32, more: f32) -> usize {
    if widths.iter().sum::<f32>() <= room {
        return 0;
    }
    let mut left = room - more;
    let fitting = widths.iter().rev().take_while(|&&width| {
        left -= width;
        left >= 0.0
    });
    widths.len() - fitting.count().clamp(1, widths.len().max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_an_address_is_what_one_wants_to_see() {
        let widths = [50.0, 60.0, 70.0, 80.0];
        for (room, first) in [
            (260.0, 0),
            (259.0, 1),
            (240.0, 1),
            (239.0, 2),
            (180.0, 2),
            (179.0, 3),
            // There is not even room for the last one, which is cut off then.
            (10.0, 3),
        ] {
            assert_eq!(first_shown(&widths, room, 30.0), first, "{room}");
        }
        assert_eq!(first_shown(&[90.0], 10.0, 30.0), 0);
    }
}
