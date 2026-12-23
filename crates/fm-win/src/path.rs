use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

/// The form of an absolute path that Windows takes literally: no length limit, and names
/// like `NUL` or `dot.` mean the file of that name.
pub(crate) fn verbatim(path: &Path) -> OsString {
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    let slashes: Vec<u16> = r"\\".encode_utf16().collect();
    let prefix: Vec<u16> = r"\\?\".encode_utf16().collect();
    if units.starts_with(&prefix) {
        return path.as_os_str().to_owned();
    }
    let mut verbatim;
    if let Some(share) = units.strip_prefix(slashes.as_slice()) {
        verbatim = OsString::from(r"\\?\UNC\");
        verbatim.push(OsString::from_wide(share));
    } else {
        verbatim = OsString::from(r"\\?\");
        verbatim.push(path);
    }
    verbatim
}

/// Whether the path still means the same after Windows drops trailing dots and spaces and
/// maps device names.
pub(crate) fn survives_clean_up(path: &Path) -> bool {
    std::path::absolute(path).is_ok_and(|cleaned| cleaned.as_os_str() == path.as_os_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_forms() {
        for (path, expected) in [
            (r"C:\a", r"\\?\C:\a"),
            (r"\\server\share\a.", r"\\?\UNC\server\share\a."),
            (r"\\?\C:\a", r"\\?\C:\a"),
        ] {
            assert_eq!(verbatim(path.as_ref()).to_string_lossy(), expected);
        }
    }

    #[test]
    fn only_paths_windows_would_change_need_the_verbatim_form() {
        for (path, survives) in [
            (r"C:\a\b.txt", true),
            (r"\\server\share\b.txt", true),
            (r"C:\a\b.txt.", false),
            (r"C:\a \b.txt", true),
            (r"C:\a\b ", false),
        ] {
            assert_eq!(survives_clean_up(path.as_ref()), survives, "{path}");
        }
    }
}
