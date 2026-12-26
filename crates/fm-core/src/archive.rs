/// The endings of files that WinRAR unpacks, without programs and packages that only happen
/// to be archives inside.
const ENDINGS: [&str; 16] = [
    "rar", "zip", "7z", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "zst", "lz", "cab", "iso",
    "arj", "lzh",
];

/// Whether a file with this name should hold other files.
pub fn is_archive(name: &[u16]) -> bool {
    split(name).is_some_and(|(_, ending)| ENDINGS.contains(&&*ending))
}

/// The name for a folder with what is in the archive: `a.tar.gz` becomes `a`.
pub fn unpacked_name(archive: &[u16]) -> Vec<u16> {
    let mut stem = archive;
    if let Some((before, _)) = split(stem).filter(|_| is_archive(stem)) {
        stem = before;
    }
    if let Some((before, _)) = split(stem).filter(|(_, ending)| ending == "tar") {
        stem = before;
    }
    // Windows would drop these from the name of a folder.
    let is_dropped = |unit: &u16| *unit == u16::from(b'.') || *unit == u16::from(b' ');
    let end = stem.iter().rposition(|unit| !is_dropped(unit));
    end.map_or_else(|| archive.to_vec(), |end| stem[..=end].to_vec())
}

/// What is before and after the last dot. A name that only begins with one has no ending.
fn split(name: &[u16]) -> Option<(&[u16], String)> {
    let dot = name.iter().rposition(|&unit| unit == u16::from(b'.'))?;
    let ending = String::from_utf16(&name[dot + 1..]).ok()?;
    (dot > 0).then(|| (&name[..dot], ending.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(name: &str) -> Vec<u16> {
        name.encode_utf16().collect()
    }

    #[test]
    fn archives_are_known_by_their_name() {
        for name in ["a.rar", "Ảnh cưới.ZIP", "a.tar.gz", "a.b.7z"] {
            assert!(is_archive(&units(name)), "{name}");
        }
        for name in ["a", "zip", ".zip", "a.docx", "a.zip.txt", "a.", ""] {
            assert!(!is_archive(&units(name)), "{name}");
        }
    }

    #[test]
    fn a_folder_gets_the_name_without_the_ending() {
        for (archive, folder) in [
            ("a.rar", "a"),
            ("Ảnh cưới.zip", "Ảnh cưới"),
            ("a.tar.gz", "a"),
            ("v1.2.zip", "v1.2"),
            ("a .zip", "a"),
            ("a..zip", "a"),
            (" .zip", " .zip"),
        ] {
            assert_eq!(unpacked_name(&units(archive)), units(folder), "{archive}");
        }
    }
}
