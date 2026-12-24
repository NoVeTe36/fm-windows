/// The most UTF-16 units a name can have on every drive of Windows.
const LONGEST: usize = 255;

/// Why a name cannot be given to a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("the name is empty")]
    Empty,
    #[error("the name is longer than 255 units")]
    TooLong,
    #[error("the name holds a character that Windows does not allow")]
    BadCharacter,
    #[error("the name ends in a dot or a space")]
    BadEnd,
    #[error("Windows keeps this name for a device")]
    Device,
}

/// Whether a person can give this name to a file or folder.
///
/// Files with other names exist, made by other systems, and can be opened, renamed and
/// deleted. Many programs cannot handle them, so no new ones are made.
///
/// # Errors
///
/// Fails with what is wrong about the name.
pub fn check_new_name(name: &[u16]) -> Result<(), NameError> {
    let Some(&last) = name.last() else {
        return Err(NameError::Empty);
    };
    if name.len() > LONGEST {
        return Err(NameError::TooLong);
    }
    let is_bad = |&unit: &u16| {
        unit < 32 || u8::try_from(unit).is_ok_and(|unit| br#"<>:"/\|?*"#.contains(&unit))
    };
    if name.iter().any(is_bad) {
        return Err(NameError::BadCharacter);
    }
    if last == u16::from(b'.') || last == u16::from(b' ') {
        return Err(NameError::BadEnd);
    }
    if is_device(name) {
        return Err(NameError::Device);
    }
    Ok(())
}

/// Whether Windows takes the name for a device, whatever comes after a dot.
fn is_device(name: &[u16]) -> bool {
    let stem = name.split(|&unit| unit == u16::from(b'.')).next();
    let stem = String::from_utf16_lossy(stem.unwrap_or_default()).to_uppercase();
    let stem = stem.trim_end_matches(' ');
    if matches!(stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let number = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
    number.is_some_and(|number| {
        let mut digits = number.chars();
        matches!(digits.next(), Some('1'..='9' | '¹' | '²' | '³')) && digits.next().is_none()
    })
}

/// The name for a second file beside one with the same name: `a.txt` becomes `a (2).txt`.
///
/// A name that would get too long loses letters before the number.
pub fn numbered(name: &[u16], n: u32, is_folder: bool) -> Vec<u16> {
    let dot = name.iter().rposition(|&unit| unit == u16::from(b'.'));
    let (stem, extension) = match dot {
        Some(dot) if dot > 0 && !is_folder => name.split_at(dot),
        _ => (name, &[][..]),
    };
    let number: Vec<u16> = format!(" ({n})").encode_utf16().collect();
    // An extension that long is none.
    let (stem, extension) = if extension.len() + number.len() < LONGEST {
        (stem, extension)
    } else {
        (name, &[][..])
    };
    let mut end = stem.len().min(LONGEST - number.len() - extension.len());
    let cuts_a_pair = end < stem.len()
        && end > 0
        && (0xD800..0xDC00).contains(&stem[end - 1])
        && (0xDC00..0xE000).contains(&stem[end]);
    if cuts_a_pair {
        end -= 1;
    }
    [&stem[..end], &number, extension].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(name: &str) -> Vec<u16> {
        name.encode_utf16().collect()
    }

    #[test]
    fn names_that_can_be_given() {
        for name in [
            "a.txt",
            ".gitignore",
            "Báo cáo",
            "COM",
            "COM0",
            "COM12",
            "console",
            "a b",
        ] {
            assert_eq!(check_new_name(&units(name)), Ok(()), "{name}");
        }
        assert_eq!(check_new_name(&units(&"x".repeat(255))), Ok(()));
        // Not valid as text, but as a name.
        assert_eq!(check_new_name(&[0xD800, 0x61]), Ok(()));
    }

    #[test]
    fn names_that_cannot_be_given() {
        for (name, error) in [
            ("", NameError::Empty),
            ("a.", NameError::BadEnd),
            ("a ", NameError::BadEnd),
            ("..", NameError::BadEnd),
            ("a:b", NameError::BadCharacter),
            (r"a\b", NameError::BadCharacter),
            ("a/b", NameError::BadCharacter),
            ("a\u{1}", NameError::BadCharacter),
            ("CON", NameError::Device),
            ("nul.txt", NameError::Device),
            ("nul .txt", NameError::Device),
            ("COM¹", NameError::Device),
            ("lpt9.a.b", NameError::Device),
        ] {
            assert_eq!(check_new_name(&units(name)), Err(error), "{name}");
        }
        let long = units(&"x".repeat(256));
        assert_eq!(check_new_name(&long), Err(NameError::TooLong));
    }

    #[test]
    fn a_number_goes_before_the_extension() {
        for (name, is_folder, expected) in [
            ("a.txt", false, "a (2).txt"),
            ("a.tar.gz", false, "a.tar (2).gz"),
            (".gitignore", false, ".gitignore (2)"),
            ("v1.0", true, "v1.0 (2)"),
            ("a", false, "a (2)"),
        ] {
            let name = numbered(&units(name), 2, is_folder);
            assert_eq!(String::from_utf16(&name).unwrap(), expected);
        }
    }

    #[test]
    fn a_long_name_stays_within_the_limit() {
        let name = numbered(&units(&format!("{}.txt", "x".repeat(251))), 10, false);
        assert_eq!(name.len(), 255);
        assert!(String::from_utf16(&name).unwrap().ends_with("x (10).txt"));

        // The letter outside the first plane is left out whole.
        let name = numbered(&units(&format!("{}😀y", "x".repeat(250))), 2, false);
        let name = String::from_utf16(&name).unwrap();
        assert_eq!(name, format!("{} (2)", "x".repeat(250)));

        let name = numbered(&units(&format!("a.{}", "x".repeat(253))), 2, false);
        assert_eq!(name.len(), 255);
        assert!(String::from_utf16(&name).unwrap().ends_with("x (2)"));
    }
}
