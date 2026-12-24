use std::fmt;

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
const IO_REPARSE_TAG_LX_SYMLINK: u32 = 0xA000_001D;

/// One file or folder as the system reports it.
#[derive(Clone, Copy, Debug)]
pub struct RawEntry<'a> {
    /// UTF-16 that may hold unpaired surrogates; Windows allows them in names.
    pub name: &'a [u16],
    pub size: u64,
    /// Last write time as a `FILETIME`: 100 ns steps since 1601, UTC. 0 means unknown.
    pub modified: i64,
    pub attributes: u32,
    /// Only meaningful when `attributes` says this is a reparse point.
    pub reparse_tag: u32,
    /// Set in the list of drives, and nowhere else.
    pub drive: Option<DriveKind>,
}

/// What a drive letter stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    Other,
}

/// The names of one folder take more room than a table can address.
#[derive(Debug, thiserror::Error)]
#[error("the folder holds more names than one list can show")]
pub struct TableFull;

#[derive(Clone, Copy)]
struct Record {
    size: u64,
    modified: i64,
    name_start: u32,
    name_len: u32,
    attributes: u32,
    reparse_tag: u32,
    drive: Option<DriveKind>,
}

/// The entries of one folder, in the order the system returned them.
///
/// All names sit in one buffer, so 100,000 files take two allocations, not 100,000.
#[derive(Clone, Default)]
pub struct EntryTable {
    names: Vec<u16>,
    records: Vec<Record>,
}

impl EntryTable {
    /// Adds one entry at the end.
    ///
    /// # Errors
    ///
    /// Fails, leaving the table as it was, when the names no longer fit.
    pub fn push(&mut self, entry: RawEntry<'_>) -> Result<(), TableFull> {
        let name_start = u32::try_from(self.names.len()).map_err(|_| TableFull)?;
        let name_len = u32::try_from(entry.name.len()).map_err(|_| TableFull)?;
        name_start.checked_add(name_len).ok_or(TableFull)?;
        // Row numbers are `u32` as well.
        u32::try_from(self.records.len() + 1).map_err(|_| TableFull)?;
        self.names.extend_from_slice(entry.name);
        self.records.push(Record {
            size: entry.size,
            modified: entry.modified,
            name_start,
            name_len,
            attributes: entry.attributes,
            reparse_tag: entry.reparse_tag,
            drive: entry.drive,
        });
        Ok(())
    }

    /// Adds all entries of `batch` at the end.
    ///
    /// # Errors
    ///
    /// Fails, leaving the table as it was, when the names no longer fit.
    pub fn append(&mut self, batch: &EntryTable) -> Result<(), TableFull> {
        let offset = u32::try_from(self.names.len()).map_err(|_| TableFull)?;
        u32::try_from(self.names.len() + batch.names.len()).map_err(|_| TableFull)?;
        u32::try_from(self.records.len() + batch.records.len()).map_err(|_| TableFull)?;
        self.names.extend_from_slice(&batch.names);
        self.records
            .extend(batch.records.iter().map(|record| Record {
                name_start: record.name_start + offset,
                ..*record
            }));
        Ok(())
    }

    /// How many entries there are.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether there are no entries.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The entry at `ix`, or `None` past the end.
    pub fn get(&self, ix: u32) -> Option<Entry<'_>> {
        let record = self.records.get(ix as usize)?;
        let start = record.name_start as usize;
        let name = self.names.get(start..start + record.name_len as usize)?;
        Some(Entry { name, record })
    }

    /// All entries, first to last.
    pub fn iter(&self) -> impl Iterator<Item = Entry<'_>> {
        (0..self.records.len() as u32).filter_map(|ix| self.get(ix))
    }
}

impl fmt::Debug for EntryTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntryTable")
            .field("len", &self.len())
            .finish_non_exhaustive()
    }
}

/// One file or folder in an [`EntryTable`].
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    name: &'a [u16],
    record: &'a Record,
}

impl<'a> Entry<'a> {
    /// The exact name, for building paths.
    pub fn name(&self) -> &'a [u16] {
        self.name
    }

    /// The entry as it was added.
    pub fn raw(&self) -> RawEntry<'a> {
        RawEntry {
            name: self.name,
            size: self.record.size,
            modified: self.record.modified,
            attributes: self.record.attributes,
            reparse_tag: self.record.reparse_tag,
            drive: self.record.drive,
        }
    }

    /// The name for the screen. Units that are not valid Unicode show as `U+FFFD`.
    pub fn display_name(&self) -> String {
        String::from_utf16_lossy(self.name)
    }

    pub fn size(&self) -> u64 {
        self.record.size
    }

    /// Last write time as a `FILETIME`; 0 means unknown.
    pub fn modified(&self) -> i64 {
        self.record.modified
    }

    pub fn attributes(&self) -> u32 {
        self.record.attributes
    }

    pub fn is_folder(&self) -> bool {
        self.has(FILE_ATTRIBUTE_DIRECTORY)
    }

    /// What kind of drive this is, in the list of drives.
    pub fn drive(&self) -> Option<DriveKind> {
        self.record.drive
    }

    /// Whether Explorer would leave this out by default.
    pub fn is_hidden(&self) -> bool {
        self.has(FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)
    }

    /// Whether reading the content would download it first, as with OneDrive.
    pub fn is_cloud_only(&self) -> bool {
        self.has(
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_OFFLINE,
        )
    }

    /// Whether this only points at another file or folder.
    pub fn is_link(&self) -> bool {
        self.has(FILE_ATTRIBUTE_REPARSE_POINT)
            && matches!(
                self.record.reparse_tag,
                IO_REPARSE_TAG_MOUNT_POINT | IO_REPARSE_TAG_SYMLINK | IO_REPARSE_TAG_LX_SYMLINK
            )
    }

    /// What follows the last dot. Empty for folders and for names like `.gitignore`.
    pub fn extension(&self) -> &'a [u16] {
        if self.is_folder() {
            return &[];
        }
        match self.name.iter().rposition(|&unit| unit == u16::from(b'.')) {
            None | Some(0) => &[],
            Some(dot) => &self.name[dot + 1..],
        }
    }

    fn has(&self, any_of: u32) -> bool {
        self.record.attributes & any_of != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn raw(name: &[u16], attributes: u32) -> RawEntry<'_> {
        RawEntry {
            name,
            size: 0,
            modified: 0,
            attributes,
            reparse_tag: 0,
            drive: None,
        }
    }

    fn table_with(raw: RawEntry<'_>) -> EntryTable {
        let mut table = EntryTable::default();
        table.push(raw).unwrap();
        table
    }

    #[test]
    fn a_name_that_is_not_valid_unicode_survives_push_and_append() {
        let broken = [u16::from(b'a'), 0xD800, u16::from(b'b')];
        let batch = table_with(raw(&broken, 0));
        let mut table = table_with(raw(&utf16("first"), 0));

        table.append(&batch).unwrap();

        assert_eq!(table.len(), 2);
        assert_eq!(table.get(0).unwrap().name(), utf16("first"));
        assert_eq!(table.get(1).unwrap().name(), broken);
        assert_eq!(table.get(1).unwrap().display_name(), "a\u{FFFD}b");
    }

    #[test]
    fn append_keeps_every_field() {
        let name = utf16("photo.jpg");
        let batch = table_with(RawEntry {
            name: &name,
            size: 5_000_000_000,
            modified: 133_000_000_000_000_000,
            attributes: 0x20,
            reparse_tag: 7,
            drive: Some(DriveKind::Network),
        });
        let mut table = EntryTable::default();

        table.append(&batch).unwrap();

        let entry = table.get(0).unwrap();
        assert_eq!(entry.size(), 5_000_000_000);
        assert_eq!(entry.modified(), 133_000_000_000_000_000);
        assert_eq!(entry.attributes(), 0x20);
        assert_eq!(entry.drive(), Some(DriveKind::Network));
    }

    #[test]
    fn an_index_past_the_end_is_none() {
        assert!(EntryTable::default().is_empty());
        assert!(EntryTable::default().get(0).is_none());
    }

    #[test]
    fn extensions() {
        for (name, attributes, expected) in [
            (".gitignore", 0, ""),
            ("a.tar.gz", 0, "gz"),
            ("README", 0, ""),
            ("ends.", 0, ""),
            ("v1.2", FILE_ATTRIBUTE_DIRECTORY, ""),
        ] {
            let name = utf16(name);
            let table = table_with(raw(&name, attributes));
            assert_eq!(table.get(0).unwrap().extension(), utf16(expected));
        }
    }

    #[test]
    fn hidden_means_hidden_or_system() {
        for (attributes, hidden) in [(0, false), (0x2, true), (0x4, true), (0x20, false)] {
            let table = table_with(raw(&[65], attributes));
            assert_eq!(table.get(0).unwrap().is_hidden(), hidden, "{attributes:#x}");
        }
    }

    #[test]
    fn cloud_only_means_reading_would_download() {
        for (attributes, cloud) in [
            (0, false),
            (0x0040_0000, true),
            (0x0004_0000, true),
            (0x1000, true),
        ] {
            let table = table_with(raw(&[65], attributes));
            assert_eq!(table.get(0).unwrap().is_cloud_only(), cloud);
        }
    }

    #[test]
    fn links_are_told_apart_from_other_reparse_points() {
        const ONEDRIVE: u32 = 0x9000_001A;
        for (reparse_tag, link) in [
            (0xA000_000C, true),
            (0xA000_0003, true),
            (0xA000_001D, true),
            (ONEDRIVE, false),
        ] {
            let table = table_with(RawEntry {
                reparse_tag,
                ..raw(&[65], FILE_ATTRIBUTE_REPARSE_POINT)
            });
            assert_eq!(table.get(0).unwrap().is_link(), link, "{reparse_tag:#x}");
        }
        // The tag means nothing without the attribute.
        let table = table_with(RawEntry {
            reparse_tag: 0xA000_000C,
            ..raw(&[65], 0)
        });
        assert!(!table.get(0).unwrap().is_link());
    }
}
