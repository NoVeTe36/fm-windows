use std::cmp::Ordering;

use crate::{EntryTable, Filter};

/// How many entries to handle between two looks at whether to stop.
const CHECK_EVERY: usize = 1024;

/// The order of names in the person's language.
pub trait Collation: Send + Sync {
    /// Appends a key for `name`; comparing the bytes of two keys compares the names.
    fn key(&self, name: &[u16], out: &mut Vec<u8>);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Name,
    Modified,
    /// By extension.
    Kind,
    Size,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sort {
    pub by: SortBy,
    pub descending: bool,
}

/// Sort keys for a whole table, in one buffer.
struct Keys {
    bytes: Vec<u8>,
    ends: Vec<usize>,
}

impl Keys {
    fn of(&self, ix: u32) -> &[u8] {
        let ix = ix as usize;
        let start = if ix == 0 { 0 } else { self.ends[ix - 1] };
        &self.bytes[start..self.ends[ix]]
    }
}

/// The row numbers of `table` in the asked order, folders first either way.
///
/// Equal entries are ordered by name, then as in the table. Gives `None` once
/// `cancelled` says so.
pub fn sorted(
    table: &EntryTable,
    sort: Sort,
    names: &dyn Collation,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<u32>> {
    let mut keys = Keys {
        bytes: Vec::new(),
        ends: Vec::with_capacity(table.len()),
    };
    // For sorting by kind: a second set of keys, for the extensions.
    let mut kinds = Keys {
        bytes: Vec::new(),
        ends: Vec::new(),
    };
    // Everything a comparison reads first, side by side in memory.
    let mut rows = Vec::with_capacity(table.len());
    for (ix, entry) in table.iter().enumerate() {
        if ix % CHECK_EVERY == 0 && cancelled() {
            return None;
        }
        let key_start = keys.bytes.len();
        names.key(entry.name(), &mut keys.bytes);
        keys.ends.push(keys.bytes.len());
        let mut kind_start = 0;
        if sort.by == SortBy::Kind {
            kind_start = kinds.bytes.len();
            names.key(entry.extension(), &mut kinds.bytes);
            kinds.ends.push(kinds.bytes.len());
        }
        let value = match sort.by {
            SortBy::Name => leading_bytes(&keys.bytes[key_start..]),
            SortBy::Kind => leading_bytes(&kinds.bytes[kind_start..]),
            // The size of a folder's own record says nothing to a person.
            SortBy::Size if entry.is_folder() => 0,
            SortBy::Size => entry.size(),
            SortBy::Modified => u64::try_from(entry.modified()).unwrap_or(0),
        };
        rows.push(Row {
            is_file: !entry.is_folder(),
            value,
            ix: ix as u32,
        });
    }
    if cancelled() {
        return None;
    }

    rows.sort_unstable_by(|a, b| {
        let by_value = a.value.cmp(&b.value).then_with(|| match sort.by {
            SortBy::Name => keys.of(a.ix).cmp(keys.of(b.ix)),
            SortBy::Kind => kinds.of(a.ix).cmp(kinds.of(b.ix)),
            SortBy::Size | SortBy::Modified => Ordering::Equal,
        });
        let by_value = if sort.descending {
            by_value.reverse()
        } else {
            by_value
        };
        a.is_file
            .cmp(&b.is_file)
            .then(by_value)
            .then_with(|| keys.of(a.ix).cmp(keys.of(b.ix)))
            .then(a.ix.cmp(&b.ix))
    });
    if cancelled() {
        return None;
    }
    Some(rows.into_iter().map(|row| row.ix).collect())
}

struct Row {
    is_file: bool,
    /// The number to sort by, or the start of the key, which settles most comparisons.
    value: u64,
    ix: u32,
}

/// The first eight bytes as a number that compares as they do.
fn leading_bytes(key: &[u8]) -> u64 {
    let mut leading = [0; 8];
    let len = key.len().min(8);
    leading[..len].copy_from_slice(&key[..len]);
    u64::from_be_bytes(leading)
}

/// What a list shows of a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Visible {
    /// Row numbers of the table, in the order shown.
    pub order: Vec<u32>,
    /// How many entries are left out for being hidden, whatever the filter.
    pub hidden: usize,
}

/// Leaves out what the filter or the hidden attribute excludes, keeping the order.
///
/// Gives `None` once `cancelled` says so.
pub fn visible(
    table: &EntryTable,
    sorted: &[u32],
    filter: &Filter,
    show_hidden: bool,
    cancelled: &dyn Fn() -> bool,
) -> Option<Visible> {
    let mut visible = Visible::default();
    let mut buffer = String::new();
    for rows in sorted.chunks(CHECK_EVERY) {
        if cancelled() {
            return None;
        }
        for &ix in rows {
            let Some(entry) = table.get(ix) else {
                continue;
            };
            if !show_hidden && entry.is_hidden() {
                visible.hidden += 1;
            } else if filter.matches_using(entry.name(), &mut buffer) {
                visible.order.push(ix);
            }
        }
    }
    Some(visible)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RawEntry;

    const FOLDER: u32 = 0x10;
    const HIDDEN: u32 = 0x2;

    /// Compares names by byte, so the tests do not depend on a language.
    struct ByUnit;
    impl Collation for ByUnit {
        fn key(&self, name: &[u16], out: &mut Vec<u8>) {
            out.extend(name.iter().flat_map(|unit| unit.to_be_bytes()));
        }
    }

    fn table(entries: &[(&str, u32, u64, i64)]) -> EntryTable {
        let mut table = EntryTable::default();
        for &(name, attributes, size, modified) in entries {
            let name: Vec<u16> = name.encode_utf16().collect();
            table
                .push(RawEntry {
                    name: &name,
                    size,
                    modified,
                    attributes,
                    reparse_tag: 0,
                    drive: None,
                })
                .unwrap();
        }
        table
    }

    fn names(table: &EntryTable, order: &[u32]) -> Vec<String> {
        order
            .iter()
            .map(|&ix| table.get(ix).unwrap().display_name())
            .collect()
    }

    fn sort_names(table: &EntryTable, by: SortBy, descending: bool) -> Vec<String> {
        let order = sorted(table, Sort { by, descending }, &ByUnit, &|| false).unwrap();
        names(table, &order)
    }

    fn sample() -> EntryTable {
        table(&[
            ("b.txt", 0, 10, 3),
            ("z", FOLDER, 4096, 1),
            ("a.txt", 0, 10, 2),
            ("c.doc", 0, 5, 9),
            ("y", FOLDER, 0, 2),
        ])
    }

    #[test]
    fn folders_come_first_in_both_directions() {
        assert_eq!(
            sort_names(&sample(), SortBy::Name, false),
            ["y", "z", "a.txt", "b.txt", "c.doc"]
        );
        assert_eq!(
            sort_names(&sample(), SortBy::Name, true),
            ["z", "y", "c.doc", "b.txt", "a.txt"]
        );
    }

    #[test]
    fn equal_values_fall_back_to_the_name() {
        assert_eq!(
            sort_names(&sample(), SortBy::Size, false),
            ["y", "z", "c.doc", "a.txt", "b.txt"]
        );
        assert_eq!(
            sort_names(&sample(), SortBy::Size, true),
            ["y", "z", "a.txt", "b.txt", "c.doc"]
        );
        assert_eq!(
            sort_names(&sample(), SortBy::Kind, false),
            ["y", "z", "c.doc", "a.txt", "b.txt"]
        );
        assert_eq!(
            sort_names(&sample(), SortBy::Modified, true),
            ["y", "z", "c.doc", "b.txt", "a.txt"]
        );
    }

    #[test]
    fn equal_names_keep_the_order_of_the_table() {
        let table = table(&[("a", 0, 0, 0), ("a", 0, 0, 0), ("a", 0, 0, 0)]);
        for descending in [false, true] {
            let sort = Sort {
                by: SortBy::Name,
                descending,
            };
            assert_eq!(
                sorted(&table, sort, &ByUnit, &|| false).unwrap(),
                [0, 1, 2],
                "{descending}"
            );
        }
    }

    #[test]
    fn a_cancelled_sort_or_filter_gives_nothing() {
        let table = sample();
        assert!(sorted(&table, Sort::default(), &ByUnit, &|| true).is_none());
        assert!(visible(&table, &[0, 1], &Filter::new(""), true, &|| true).is_none());
    }

    #[test]
    fn visible_keeps_the_order_and_counts_what_is_hidden() {
        let table = table(&[
            ("b1", 0, 0, 0),
            ("a1", HIDDEN, 0, 0),
            ("b2", HIDDEN, 0, 0),
            ("b3", 0, 0, 0),
        ]);
        let order = [3, 2, 1, 0];
        let filter = Filter::new("b");

        let without = visible(&table, &order, &filter, false, &|| false).unwrap();
        assert_eq!(names(&table, &without.order), ["b3", "b1"]);
        assert_eq!(without.hidden, 2);

        let with = visible(&table, &order, &filter, true, &|| false).unwrap();
        assert_eq!(names(&table, &with.order), ["b3", "b2", "b1"]);
        assert_eq!(with.hidden, 0);
    }
}
