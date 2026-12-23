use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use anyhow::{Result, bail};
use fm_core::Location;

/// Where to begin: the folder given on the command line, else the person's own.
pub fn location(args: &[OsString], home: Option<PathBuf>) -> Result<Location> {
    let path = match args {
        [] => home,
        // As a command line does, `.` means the folder one is in.
        [path] if !path.is_empty() => Some(std::path::absolute(without_quote(path))?),
        [_] => None,
        _ => bail!(
            "fm nhận nhiều nhất một đường dẫn. Đường dẫn có dấu cách cần nằm trong dấu ngoặc kép."
        ),
    };
    // Something odd there is shown as an error in the window, with a way out of it.
    Ok(path
        .and_then(|path| Location::parse(path.as_os_str()).ok())
        .unwrap_or(Location::Drives))
}

/// Undoes what Windows makes of `"D:\"`: it takes `\"` for a quote inside the path, which no
/// path can have.
fn without_quote(path: &OsStr) -> Cow<'_, OsStr> {
    match path.to_str().and_then(|path| path.strip_suffix('"')) {
        Some(path) => Cow::Owned(format!("{path}\\").into()),
        None => Cow::Borrowed(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(args: &[&str], home: Option<&str>) -> Result<Location> {
        let args: Vec<_> = args.iter().map(OsString::from).collect();
        location(&args, home.map(PathBuf::from))
    }

    fn folder(path: &str) -> Location {
        Location::Folder(PathBuf::from(path))
    }

    #[test]
    fn the_command_line_wins_over_the_home_folder() {
        let home = Some(r"C:\Users\me");
        assert_eq!(start(&[], home).unwrap(), folder(r"C:\Users\me"));
        assert_eq!(start(&[r"D:\x y"], home).unwrap(), folder(r"D:\x y"));
        assert_eq!(start(&[], None).unwrap(), Location::Drives);
        assert_eq!(start(&[""], home).unwrap(), Location::Drives);
    }

    #[test]
    fn a_relative_path_starts_from_the_current_folder() {
        let here = std::env::current_dir().unwrap();
        assert_eq!(start(&["."], None).unwrap(), Location::Folder(here.clone()));
        assert_eq!(
            start(&["sub"], None).unwrap(),
            Location::Folder(here.join("sub"))
        );
    }

    /// Windows reads `\"` as a quote that belongs to the path.
    #[test]
    fn a_quoted_path_may_end_in_a_backslash() {
        // Without the backslash, a drive means its current folder.
        let here = std::env::current_dir().unwrap();
        let root = here.ancestors().last().unwrap().to_str().unwrap();
        let quoted = root.replace('\\', "\"");
        assert_eq!(start(&[&quoted], None).unwrap(), folder(root));
        assert_eq!(start(&["D:\\x y\""], None).unwrap(), folder(r"D:\x y"));
    }

    #[test]
    fn more_than_one_path_is_an_error() {
        assert!(start(&["a", "b"], None).is_err());
    }
}
