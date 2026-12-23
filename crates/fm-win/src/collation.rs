use fm_core::Collation;
use windows::Win32::Foundation::LPARAM;
use windows::Win32::Globalization::{
    LCMAP_SORTKEY, LCMapStringEx, LINGUISTIC_IGNORECASE, SORT_DIGITSASNUMBERS,
};
use windows::core::PCWSTR;

/// Orders names as the person's language does, with numbers by value.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsCollation;

impl Collation for WindowsCollation {
    fn key(&self, name: &[u16], out: &mut Vec<u8>) {
        if name.is_empty() {
            return;
        }
        // Enough for almost every file name, so one call is the rule.
        let mut short = [0; 1024];
        let len = sort_key(name, Some(&mut short));
        if len > 0 {
            out.extend(bytes(&short).take(len));
            return;
        }
        let needed = sort_key(name, None);
        let mut long = vec![0; needed];
        let len = if needed > 0 {
            sort_key(name, Some(&mut long))
        } else {
            0
        };
        if len > 0 {
            out.extend(bytes(&long).take(len));
        } else {
            // Windows gives no key: any fixed order beats losing the entry.
            out.extend(name.iter().flat_map(|unit| unit.to_be_bytes()));
        }
    }
}

/// Writes the key of `name` and returns its length in bytes; 0 means failure.
///
/// Without a buffer it only returns the length.
fn sort_key(name: &[u16], buffer: Option<&mut [u16]>) -> usize {
    let flags = LCMAP_SORTKEY | SORT_DIGITSASNUMBERS.0 | LINGUISTIC_IGNORECASE.0;
    // SAFETY: Both slices are valid for their length during the call. For sort keys the
    // function counts the buffer in bytes, and is told the number of `u16`, half of what
    // is there. A null locale name means the user's own locale.
    let len = unsafe {
        LCMapStringEx(
            PCWSTR::null(),
            flags,
            name,
            buffer,
            None,
            None,
            LPARAM::default(),
        )
    };
    usize::try_from(len).unwrap_or(0)
}

/// The bytes of a buffer in the order they lie in memory.
fn bytes(units: &[u16]) -> impl Iterator<Item = u8> {
    units.iter().flat_map(|unit| unit.to_ne_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(mut names: Vec<&str>) -> Vec<&str> {
        names.sort_by_key(|name| {
            let mut key = Vec::new();
            let name: Vec<u16> = name.encode_utf16().collect();
            WindowsCollation.key(&name, &mut key);
            key
        });
        names
    }

    #[test]
    fn numbers_sort_by_value() {
        assert_eq!(
            sorted(vec!["file 10", "file 2", "file 1"]),
            ["file 1", "file 2", "file 10"]
        );
    }

    #[test]
    fn accented_letters_sort_with_their_language() {
        assert_eq!(sorted(vec!["Ba", "Ảnh", "An"]), ["An", "Ảnh", "Ba"]);
    }

    #[test]
    fn keys_are_added_to_what_is_there() {
        let mut keys = vec![7];
        WindowsCollation.key(&[65], &mut keys);
        assert!(keys.len() > 1 && keys[0] == 7);
    }

    #[test]
    fn any_name_gets_a_key() {
        for name in [vec![], vec![0xD800], vec![65; 40_000]] {
            WindowsCollation.key(&name, &mut Vec::new());
        }
    }

    /// Files from a Mac have accents as separate characters.
    #[test]
    fn decomposed_names_sort_like_composed_ones() {
        let key = |name: &str| {
            let mut key = Vec::new();
            WindowsCollation.key(&name.encode_utf16().collect::<Vec<_>>(), &mut key);
            key
        };
        assert_eq!(key("Vi\u{1ec7}t"), key("Vie\u{323}\u{302}t"));
        assert_eq!(key("\u{1ea2}nh"), key("A\u{309}nh"));
    }
}
