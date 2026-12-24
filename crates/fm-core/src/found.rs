use std::collections::HashSet;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use crate::{EntryTable, RawEntry, TableFull, child_path};

/// Entries from many folders in one table, each of which still knows where it is.
#[derive(Clone, Debug, Default)]
pub struct Found {
    table: EntryTable,
    folders: Vec<PathBuf>,
    /// Entries of one folder come together, so this has only the first row of each group.
    groups: Vec<Group>,
}

#[derive(Clone, Copy, Debug)]
struct Group {
    start: u32,
    folder: u32,
}

impl Found {
    /// Entries that are all in `folder`, or in none, as in the list of drives.
    pub fn in_folder(folder: Option<PathBuf>, table: EntryTable) -> Self {
        let groups = match folder {
            Some(_) => vec![Group {
                start: 0,
                folder: 0,
            }],
            None => Vec::new(),
        };
        Self {
            table,
            folders: folder.into_iter().collect(),
            groups,
        }
    }

    /// Adds a folder that entries can be in, and gives its number.
    ///
    /// # Errors
    ///
    /// Fails when there are more folders than numbers.
    pub fn add_folder(&mut self, path: PathBuf) -> Result<u32, TableFull> {
        let number = u32::try_from(self.folders.len()).map_err(|_| TableFull)?;
        self.folders.push(path);
        Ok(number)
    }

    /// Adds one entry of a folder at the end.
    ///
    /// # Errors
    ///
    /// Fails, leaving everything as it was, when the names no longer fit.
    pub fn push(&mut self, folder: u32, entry: RawEntry<'_>) -> Result<(), TableFull> {
        let start = u32::try_from(self.table.len()).map_err(|_| TableFull)?;
        self.table.push(entry)?;
        if self.groups.last().is_none_or(|last| last.folder != folder) {
            self.groups.push(Group { start, folder });
        }
        Ok(())
    }

    /// Adds everything in `batch` at the end.
    ///
    /// # Errors
    ///
    /// Fails, leaving everything as it was, when the names no longer fit.
    pub fn append(&mut self, batch: &Found) -> Result<(), TableFull> {
        let rows = u32::try_from(self.table.len()).map_err(|_| TableFull)?;
        let mut folders = u32::try_from(self.folders.len()).map_err(|_| TableFull)?;
        u32::try_from(self.folders.len() + batch.folders.len()).map_err(|_| TableFull)?;
        self.table.append(&batch.table)?;
        let mut added = &batch.folders[..];
        // A long listing of one folder comes in many batches.
        if let ([first, rest @ ..], Some(last)) = (added, self.folders.last())
            && first == last
        {
            added = rest;
            folders -= 1;
        }
        self.folders.extend_from_slice(added);
        for group in &batch.groups {
            let folder = group.folder + folders;
            if self.groups.last().is_none_or(|last| last.folder != folder) {
                let start = group.start + rows;
                self.groups.push(Group { start, folder });
            }
        }
        Ok(())
    }

    pub fn table(&self) -> &EntryTable {
        &self.table
    }

    /// The folder that the entry at `ix` is in, if it is in one.
    pub fn folder(&self, ix: u32) -> Option<&Path> {
        self.folders
            .get(self.folder_number(ix)? as usize)
            .map(PathBuf::as_path)
    }

    /// The whole path of the entry at `ix`, if it is in a folder.
    pub fn path(&self, ix: u32) -> Option<PathBuf> {
        let name = OsString::from_wide(self.table.get(ix)?.name());
        Some(child_path(self.folder(ix)?, &name))
    }

    /// How many folders entries can be in.
    pub fn folder_count(&self) -> usize {
        self.folders.len()
    }

    /// All folders, some perhaps without entries and some more than once.
    pub fn folders(&self) -> &[PathBuf] {
        &self.folders
    }

    /// The number of the folder that the entry at `ix` is in.
    pub fn folder_number(&self, ix: u32) -> Option<u32> {
        if ix as usize >= self.table.len() {
            return None;
        }
        let after = self.groups.partition_point(|group| group.start <= ix);
        Some(self.groups.get(after.checked_sub(1)?)?.folder)
    }
}

/// Leaves out every path inside a folder that is in the list as well.
///
/// Whatever happens to the folder happens to what is in it, and must not happen twice.
pub fn without_nested(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    const SEPARATOR: u8 = b'\\';
    fn trimmed(path: &Path) -> &[u8] {
        let bytes = path.as_os_str().as_encoded_bytes();
        bytes.strip_suffix(&[SEPARATOR]).unwrap_or(bytes)
    }
    let all: HashSet<&[u8]> = paths.iter().map(|path| trimmed(path)).collect();
    let is_top: Vec<bool> = paths
        .iter()
        .map(|path| {
            let path = trimmed(path);
            !path
                .iter()
                .enumerate()
                .any(|(ix, &byte)| byte == SEPARATOR && all.contains(&path[..ix]))
        })
        .collect();
    let mut is_top = is_top.into_iter();
    let mut paths = paths;
    paths.retain(|_| is_top.next().unwrap_or(true));
    paths
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn raw(name: &[u16]) -> RawEntry<'_> {
        RawEntry {
            name,
            size: 0,
            modified: 0,
            attributes: 0,
            reparse_tag: 0,
            drive: None,
        }
    }

    fn found(folders: &[(&str, &[&str])]) -> Found {
        let mut found = Found::default();
        for (folder, names) in folders {
            let folder = found.add_folder(folder.into()).unwrap();
            for name in *names {
                let name: Vec<u16> = name.encode_utf16().collect();
                found.push(folder, raw(&name)).unwrap();
            }
        }
        found
    }

    fn paths(found: &Found) -> Vec<String> {
        (0..found.table().len() as u32)
            .map(|ix| found.path(ix).unwrap().to_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn append_keeps_every_row_in_its_folder() {
        let mut all = found(&[(r"C:\", &["a"]), (r"C:\x", &["b", "c"])]);
        all.append(&found(&[
            (r"C:\x", &["d"]),
            (r"C:\none", &[]),
            (r"C:\y", &["a"]),
        ]))
        .unwrap();
        all.append(&Found::default()).unwrap();
        all.append(&found(&[(r"C:\x", &["e"])])).unwrap();
        assert_eq!(
            paths(&all),
            [
                r"C:\a", r"C:\x\b", r"C:\x\c", r"C:\x\d", r"C:\y\a", r"C:\x\e"
            ]
        );
        assert_eq!(all.folder(6), None);
        assert_eq!(all.path(6), None);
    }

    #[test]
    fn a_long_folder_is_named_once() {
        let mut all = Found::default();
        for _ in 0..100 {
            all.append(&found(&[(r"C:\x", &["a", "b"])])).unwrap();
        }
        assert_eq!(all.folders().len(), 1);
        assert_eq!(all.groups.len(), 1);
        assert_eq!(all.folder(199), Some(Path::new(r"C:\x")));
    }

    #[test]
    fn drives_are_in_no_folder() {
        let mut table = EntryTable::default();
        table.push(raw(&[67, 58])).unwrap();
        let mut found = Found::default();
        found.append(&Found::in_folder(None, table)).unwrap();
        assert_eq!(found.table().len(), 1);
        assert_eq!(found.folder(0), None);
        assert_eq!(found.path(0), None);
    }

    #[test]
    fn names_that_are_not_unicode_survive() {
        let mut found = Found::default();
        let folder = OsString::from_wide(&[67, 58, 92, 0xDC00]);
        let number = found.add_folder(folder.clone().into()).unwrap();
        found.push(number, raw(&[0xD800, 65])).unwrap();
        let mut path = folder;
        path.push("\\");
        path.push(OsString::from_wide(&[0xD800, 65]));
        assert_eq!(found.path(0), Some(path.into()));
    }

    #[test]
    fn nested_paths_are_left_out() {
        let kept = |paths: &[&str]| -> Vec<PathBuf> {
            without_nested(paths.iter().map(PathBuf::from).collect())
        };
        assert_eq!(
            kept(&[r"C:\a\b.txt", r"C:\a", r"C:\ab", r"C:\a\c\d"]),
            [Path::new(r"C:\a"), Path::new(r"C:\ab")]
        );
        assert_eq!(kept(&[r"D:\", r"D:\x"]), [Path::new(r"D:\")]);
        assert_eq!(kept(&[r"\\s\h\x", r"\\s\h\x\y"]), [Path::new(r"\\s\h\x")]);
    }

    #[test]
    fn many_paths_are_quick() {
        let paths: Vec<PathBuf> = (0..100_000)
            .map(|ix| {
                format!(
                    r"C:\Users\someone\Documents\work\{}\file {ix}.txt",
                    ix % 500
                )
                .into()
            })
            .collect();
        let start = Instant::now();
        assert_eq!(without_nested(paths).len(), 100_000);
        // The limit is for the release build; this one is not optimized.
        let limit = if cfg!(debug_assertions) { 2000 } else { 200 };
        assert!(start.elapsed() < Duration::from_millis(limit));
    }
}
