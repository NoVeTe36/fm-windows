use std::cmp::Ordering;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use crate::{EntryTable, Filter, Found};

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
    /// By the folder the entries are in. In one folder, that is the order of the names.
    Folder,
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
    sorted_by(
        table,
        sort,
        names,
        &|_| 0,
        &|_, _| Ordering::Equal,
        cancelled,
    )
}

/// Like [`sorted`], for entries from many folders. Those of the same name are ordered by their
/// folder, so that they are in the same place when the same is found once more.
pub fn sorted_found(
    found: &Found,
    sort: Sort,
    names: &dyn Collation,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<u32>> {
    let ranks = if sort.by == SortBy::Folder {
        folder_ranks(found, names)
    } else {
        Vec::new()
    };
    let rank = |ix| {
        let number = found.folder_number(ix)?;
        ranks.get(number as usize).copied()
    };
    let path = |ix| found.folder(ix).map(Path::as_os_str);
    sorted_by(
        found.table(),
        sort,
        names,
        &|ix| rank(ix).unwrap_or(0),
        &|a, b| path(a).cmp(&path(b)),
        cancelled,
    )
}

/// The place of each folder in the order of their paths, the same for the same path.
fn folder_ranks(found: &Found, names: &dyn Collation) -> Vec<u64> {
    let mut folders: Vec<_> = found
        .folders()
        .iter()
        .enumerate()
        .map(|(number, path)| {
            let mut key = Vec::new();
            for part in path {
                let part: Vec<u16> = part.encode_wide().collect();
                names.key(&part, &mut key);
                // Folders come before what is in them, whatever their neighbors are called.
                key.push(0);
            }
            (key, path, number)
        })
        .collect();
    folders.sort_unstable();
    let mut ranks = vec![0; folders.len()];
    let mut rank = 0;
    let mut last = None;
    for (_, path, number) in &folders {
        if last.replace(*path) != Some(*path) {
            rank += 1;
        }
        ranks[*number] = rank;
    }
    ranks
}

fn sorted_by(
    table: &EntryTable,
    sort: Sort,
    names: &dyn Collation,
    folder: &dyn Fn(u32) -> u64,
    of_same_name: &dyn Fn(u32, u32) -> Ordering,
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
            SortBy::Folder => folder(ix as u32),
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
            SortBy::Size | SortBy::Modified | SortBy::Folder => Ordering::Equal,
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
            .then_with(|| of_same_name(a.ix, b.ix))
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
    fn entries_of_many_folders_sort_by_their_folder() {
        let mut found = Found::default();
        for (folder, names) in [
            (r"C:\b", ["z", "a"]),
            (r"C:\a b", ["y", "x"]),
            (r"C:\a\c", ["w", "v"]),
            (r"C:\a", ["u", "t"]),
            (r"C:\b", ["s", "b"]),
        ] {
            let folder = found.add_folder(folder.into()).unwrap();
            for entry in table(&names.map(|name| (name, 0, 0, 0))).iter() {
                found.push(folder, entry.raw()).unwrap();
            }
        }
        for (descending, expected) in [
            (false, ["t", "u", "v", "w", "x", "y", "a", "b", "s", "z"]),
            (true, ["a", "b", "s", "z", "x", "y", "v", "w", "t", "u"]),
        ] {
            let by = SortBy::Folder;
            let order = sorted_found(&found, Sort { by, descending }, &ByUnit, &|| false).unwrap();
            assert_eq!(names(found.table(), &order), expected);
        }
    }

    #[test]
    fn the_same_name_is_ordered_by_folder() {
        let mut found = Found::default();
        for folder in [r"C:\c", r"C:\a", r"C:\b"] {
            let number = found.add_folder(folder.into()).unwrap();
            let table = table(&[("same", 0, 0, 0)]);
            found.push(number, table.get(0).unwrap().raw()).unwrap();
        }
        let order = sorted_found(&found, Sort::default(), &ByUnit, &|| false);
        assert_eq!(order, Some(vec![1, 2, 0]));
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
