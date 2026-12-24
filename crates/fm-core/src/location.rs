use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};

const SEPARATOR: u16 = b'\\' as u16;

/// Somewhere a list can show.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Location {
    /// The list of drives, above every drive.
    Drives,
    /// An absolute path. Drive and share roots end with a backslash.
    Folder(PathBuf),
}

/// A typed path that names no place.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LocationError {
    #[error("not a full path; it has to start with a drive or a \\\\server\\share")]
    NotAbsolute,
}

impl Location {
    /// Reads a path as a person types or pastes it: quoted, with `/`, or just `d:`.
    ///
    /// # Errors
    ///
    /// Fails when the path only means something together with a current folder.
    pub fn parse(text: &OsStr) -> Result<Self, LocationError> {
        let mut units: Vec<u16> = text.encode_wide().collect();
        let is_padding = |unit: &u16| b" \t\"".map(u16::from).contains(unit);
        let end = units.iter().rposition(|unit| !is_padding(unit));
        let Some(end) = end else {
            return Ok(Self::Drives);
        };
        units.truncate(end + 1);
        let start = units.iter().position(|unit| !is_padding(unit)).unwrap_or(0);
        units.drain(..start);
        let is_verbatim = units.starts_with(&[SEPARATOR, SEPARATOR, u16::from(b'?'), SEPARATOR]);
        if !is_verbatim {
            for unit in &mut units {
                if *unit == u16::from(b'/') {
                    *unit = SEPARATOR;
                }
            }
        }
        let typed = PathBuf::from(OsString::from_wide(&units));

        let mut components = typed.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(LocationError::NotAbsolute);
        };
        let mut root = match prefix.kind() {
            Prefix::DeviceNS(_) => return Err(LocationError::NotAbsolute),
            Prefix::UNC(server, share) if server.is_empty() || share.is_empty() => {
                return Err(LocationError::NotAbsolute);
            }
            Prefix::Disk(letter) => format!("{}:", char::from(letter.to_ascii_uppercase())).into(),
            _ => prefix.as_os_str().to_owned(),
        };
        root.push("\\");

        let mut names = Vec::new();
        let mut has_root = false;
        for component in components {
            match component {
                Component::RootDir => has_root = true,
                Component::Normal(name) => names.push(name),
                // Windows itself drops `..` at a root.
                Component::ParentDir => drop(names.pop()),
                Component::CurDir | Component::Prefix(_) => {}
            }
        }
        let depends_on_current_folder = !has_root && !names.is_empty();
        if depends_on_current_folder {
            return Err(LocationError::NotAbsolute);
        }
        let mut path = root;
        for name in names {
            push_name(&mut path, name);
        }
        Ok(Self::Folder(path.into()))
    }

    /// One level up. Above a drive or a share is the list of drives.
    pub fn parent(&self) -> Option<Self> {
        match self {
            Self::Drives => None,
            Self::Folder(path) => Some(match path.parent() {
                Some(parent) => Self::Folder(parent.to_owned()),
                None => Self::Drives,
            }),
        }
    }

    /// The place an entry of this list stands for.
    ///
    /// Entries of the drive list start with the drive, as in `D: Data`.
    pub fn child(&self, name: &[u16]) -> Self {
        let mut path = match self {
            Self::Drives => {
                let mut root = OsString::from_wide(&name[..name.len().min(2)]);
                root.push("\\");
                return Self::Folder(root.into());
            }
            Self::Folder(path) => path.clone().into_os_string(),
        };
        push_name(&mut path, &OsString::from_wide(name));
        Self::Folder(path.into())
    }

    /// The last part: a folder's own name, or `C:` for a drive. Empty for the drive list.
    pub fn name(&self) -> Vec<u16> {
        let Self::Folder(path) = self else {
            return Vec::new();
        };
        let name = path.file_name().or_else(|| match path.components().next() {
            Some(Component::Prefix(prefix)) => Some(prefix.as_os_str()),
            _ => None,
        });
        name.map(|name| name.encode_wide().collect())
            .unwrap_or_default()
    }

    /// The path, or `None` for the list of drives.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Drives => None,
            Self::Folder(path) => Some(path),
        }
    }
}

/// The path of `name` in `folder`, whatever the name holds.
pub fn child_path(folder: &Path, name: &OsStr) -> PathBuf {
    let mut path = folder.as_os_str().to_owned();
    push_name(&mut path, name);
    path.into()
}

/// Adds a name at the end whatever it holds; `Path::push` would obey a name like `D:\`.
fn push_name(path: &mut OsString, name: &OsStr) {
    if path.encode_wide().last() != Some(SEPARATOR) {
        path.push("\\");
    }
    path.push(name);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(path: &str) -> Location {
        Location::Folder(PathBuf::from(path))
    }

    fn parse(text: &str) -> Result<Location, LocationError> {
        Location::parse(text.as_ref())
    }

    /// `Path` treats some different spellings as equal; the text shown must be exact.
    fn text(location: &Location) -> String {
        match location {
            Location::Drives => String::new(),
            Location::Folder(path) => path.to_str().unwrap().to_owned(),
        }
    }

    #[test]
    fn typed_paths_are_cleaned_up() {
        for (typed, expected) in [
            (r#""C:\Users" "#, r"C:\Users"),
            ("d:", r"D:\"),
            (r"c:\Windows\", r"C:\Windows"),
            ("C:/Users/me", r"C:\Users\me"),
            (r"C:\a\.\b\..\c", r"C:\a\c"),
            (r"C:\..\..\a", r"C:\a"),
            (r"\\server\share", r"\\server\share\"),
            (r"\\server\share\docs", r"\\server\share\docs"),
            (
                r"\\wsl.localhost\Ubuntu\home",
                r"\\wsl.localhost\Ubuntu\home",
            ),
            (r"\\?\C:\a.\b", r"\\?\C:\a.\b"),
        ] {
            assert_eq!(text(&parse(typed).unwrap()), expected, "{typed}");
        }
    }

    #[test]
    fn nothing_typed_means_the_list_of_drives() {
        assert_eq!(parse("  ").unwrap(), Location::Drives);
    }

    #[test]
    fn paths_that_depend_on_a_current_folder_are_refused() {
        for typed in [
            r"docs\a",
            r"\Windows",
            "C:docs",
            r"\\server",
            r"\\.\PhysicalDrive0",
        ] {
            assert!(
                matches!(parse(typed), Err(LocationError::NotAbsolute)),
                "{typed}"
            );
        }
    }

    #[test]
    fn parents() {
        assert_eq!(folder(r"C:\a\b").parent(), Some(folder(r"C:\a")));
        assert_eq!(folder(r"C:\a").parent(), Some(folder(r"C:\")));
        assert_eq!(folder(r"C:\").parent(), Some(Location::Drives));
        assert_eq!(folder(r"\\server\share").parent(), Some(Location::Drives));
        assert_eq!(folder(r"\\server\share\").parent(), Some(Location::Drives));
        assert_eq!(
            folder(r"\\wsl.localhost\Ubuntu\home").parent(),
            Some(folder(r"\\wsl.localhost\Ubuntu\"))
        );
        assert_eq!(Location::Drives.parent(), None);
    }

    #[test]
    fn children() {
        let name: Vec<u16> = "sub".encode_utf16().collect();
        assert_eq!(text(&folder(r"C:\").child(&name)), r"C:\sub");
        assert_eq!(text(&folder(r"C:\a").child(&name)), r"C:\a\sub");
        assert_eq!(
            text(&folder(r"\\server\share").child(&name)),
            r"\\server\share\sub"
        );
        let drive: Vec<u16> = "D: Data".encode_utf16().collect();
        assert_eq!(text(&Location::Drives.child(&drive)), r"D:\");
    }

    #[test]
    fn a_child_cannot_replace_the_folder_it_is_in() {
        // A file system driver can report any name, and `Path::join` would jump to `D:\`.
        let name: Vec<u16> = r"D:\x".encode_utf16().collect();
        assert_eq!(text(&folder(r"C:\a").child(&name)), r"C:\a\D:\x");
    }

    #[test]
    fn a_child_keeps_a_name_that_is_not_valid_unicode() {
        use std::os::windows::ffi::OsStrExt;
        let Location::Folder(path) = folder(r"C:\").child(&[0xD800]) else {
            panic!("not a folder");
        };
        assert_eq!(path.as_os_str().encode_wide().last(), Some(0xD800));
    }

    #[test]
    fn the_name_of_a_location() {
        assert_eq!(
            folder(r"C:\a\b").name(),
            "b".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(
            folder(r"C:\").name(),
            "C:".encode_utf16().collect::<Vec<_>>()
        );
    }
}
