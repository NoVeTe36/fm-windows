//! What a text file shows, read from its first bytes.

use std::ops::RangeInclusive;

/// How much of a file says whether it is text.
const HEAD: usize = 8 * 1024;

/// Longer lines are cut, since nobody reads them and laying them out takes long.
const LONGEST_LINE: usize = 2000;

const TAB: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
    /// The code page this Windows uses for programs without Unicode.
    System,
}

/// The beginning of a text file, ready to be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextFile {
    pub lines: Vec<String>,
    pub encoding: Encoding,
    /// There is more than this in the file.
    pub is_cut: bool,
}

/// Reads the first `bytes` of a file as text, or gives nothing when they do not look like
/// text. `is_cut` says that the file goes on after them. `system` decodes the code page of
/// this Windows, for files that say nothing about how they are written.
pub fn read_text(
    bytes: &[u8],
    is_cut: bool,
    system: &dyn Fn(&[u8]) -> Option<String>,
) -> Option<TextFile> {
    let (text, encoding) = decode(bytes, is_cut, system)?;
    Some(TextFile {
        lines: lines(&text),
        encoding,
        is_cut,
    })
}

fn decode(
    bytes: &[u8],
    is_cut: bool,
    system: &dyn Fn(&[u8]) -> Option<String>,
) -> Option<(String, Encoding)> {
    if let Some(bytes) = bytes.strip_prefix(b"\xef\xbb\xbf") {
        let text = String::from_utf8_lossy(whole_letters(bytes, is_cut));
        return is_text(&text).then(|| (text.into_owned(), Encoding::Utf8));
    }
    for (mark, from_bytes) in [
        (b"\xff\xfe", u16::from_le_bytes as fn([u8; 2]) -> u16),
        (b"\xfe\xff", u16::from_be_bytes),
    ] {
        if let Some(bytes) = bytes.strip_prefix(mark) {
            let mut units: Vec<u16> = bytes
                .as_chunks()
                .0
                .iter()
                .map(|pair| from_bytes(*pair))
                .collect();
            // The first half of a letter whose second half is behind the cut.
            if is_cut && matches!(units.last(), Some(0xD800..0xDC00)) {
                units.pop();
            }
            let text = String::from_utf16_lossy(&units);
            return is_text(&text).then_some((text, Encoding::Utf16));
        }
    }
    if bytes[..bytes.len().min(HEAD)].contains(&0) {
        return None;
    }
    if let Ok(text) = str::from_utf8(whole_letters(bytes, is_cut)) {
        return is_text(text).then(|| (text.to_owned(), Encoding::Utf8));
    }
    let text = system(bytes)?;
    is_text(&text).then_some((text, Encoding::System))
}

/// The bytes without a letter that the cut goes through.
fn whole_letters(bytes: &[u8], is_cut: bool) -> &[u8] {
    match str::from_utf8(bytes) {
        // Without a length, the error is that the end came too early.
        Err(error) if is_cut && error.error_len().is_none() => &bytes[..error.valid_up_to()],
        _ => bytes,
    }
}

/// Whether the beginning has few enough control characters. In a code page, nearly all bytes
/// stand for something, so decoding alone does not tell a program from a letter.
fn is_text(text: &str) -> bool {
    let (mut all, mut odd) = (0, 0);
    for c in text.chars().take(HEAD) {
        // Tools colour their output with escape sequences.
        let is_usual = matches!(c, '\t' | '\n' | '\r' | '\x0c' | '\x1b');
        all += 1;
        odd += usize::from(c.is_control() && !is_usual);
        if c == '\0' {
            return false;
        }
    }
    odd * 50 <= all
}

fn lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut len = 0;
    let mut chars = text.chars().peekable();
    if chars.peek().is_none() {
        return lines;
    }
    while let Some(c) = chars.next() {
        if c == '\n' || c == '\r' {
            if c == '\r' {
                chars.next_if_eq(&'\n');
            }
            lines.push(std::mem::take(&mut line));
            len = 0;
            continue;
        }
        let width = if c == '\t' { TAB - len % TAB } else { 1 };
        len += width;
        if len <= LONGEST_LINE {
            match c {
                '\t' => line.extend(std::iter::repeat_n(' ', width)),
                c if is_misleading(c) => line.push(char::REPLACEMENT_CHARACTER),
                c => line.push(c),
            }
        } else if len - width <= LONGEST_LINE {
            line.push('…');
        }
    }
    // What comes behind the last line break is a line only if there is something.
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Characters that nobody sees, or that turn the text around them, so that a line looks like
/// another one.
fn is_misleading(c: char) -> bool {
    const TURNING: [RangeInclusive<char>; 5] = [
        '\u{061c}'..='\u{061c}',
        '\u{200e}'..='\u{200f}',
        '\u{2028}'..='\u{2029}',
        '\u{202a}'..='\u{202e}',
        '\u{2066}'..='\u{2069}',
    ];
    c.is_control() || TURNING.iter().any(|range| range.contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_system(_: &[u8]) -> Option<String> {
        None
    }

    fn read(bytes: &[u8]) -> Option<(Vec<String>, Encoding)> {
        read_text(bytes, false, &no_system).map(|file| (file.lines, file.encoding))
    }

    #[test]
    fn reads_the_usual_encodings() {
        let text = "Tiếng Việt\r\n𝄞";
        let expected = |encoding| {
            let lines = ["Tiếng Việt", "𝄞"].map(str::to_owned).to_vec();
            Some((lines, encoding))
        };
        let units: Vec<u16> = std::iter::once(0xFEFF).chain(text.encode_utf16()).collect();
        let little: Vec<u8> = units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        let big: Vec<u8> = units.iter().flat_map(|unit| unit.to_be_bytes()).collect();
        assert_eq!(read(text.as_bytes()), expected(Encoding::Utf8));
        let marked = [b"\xef\xbb\xbf", text.as_bytes()].concat();
        assert_eq!(read(&marked), expected(Encoding::Utf8));
        assert_eq!(read(&little), expected(Encoding::Utf16));
        assert_eq!(read(&big), expected(Encoding::Utf16));

        let old = |bytes: &[u8]| Some(bytes.iter().map(|byte| char::from(*byte)).collect());
        let file = read_text(b"caf\xe9", false, &old).unwrap();
        assert_eq!((&*file.lines[0], file.encoding), ("café", Encoding::System));
        assert_eq!(read(b"caf\xe9"), None);
    }

    #[test]
    fn a_cut_in_the_middle_of_a_letter_is_not_damage() {
        const LIMIT: usize = 1024 * 1024;
        for shift in 0..4 {
            let mut text = "x".repeat(shift);
            while text.len() < LIMIT + 3 {
                text.push_str("ệệệệệệệệ\n");
            }
            let bytes = &text.as_bytes()[..LIMIT];
            let file = read_text(bytes, true, &no_system).unwrap();
            assert_eq!(file.encoding, Encoding::Utf8);
            assert!(file.is_cut);
            assert!(file.lines.iter().all(|line| !line.contains('\u{fffd}')));
        }
        // Without the cut, half a letter means another encoding.
        assert_eq!(read(&"ệ".as_bytes()[..2]), None);
        // Half of a pair at the end of UTF-16.
        let file = read_text(b"\xff\xfea\0\x34\xd8", true, &no_system).unwrap();
        assert_eq!(file.lines, ["a"]);
    }

    #[test]
    fn a_program_is_not_text() {
        assert_eq!(read(b"MZ\x90\0\x03"), None);
        let mut late = vec![b'a'; HEAD - 1];
        late.push(0);
        assert_eq!(read(&late), None);
        assert_eq!(read(b"\xff\xfea\0\0\0"), None);
        // Compressed data without a zero.
        let noise: Vec<u8> = (0..4000_u32)
            .map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8)
            .map(|byte| byte.max(1))
            .collect();
        let old = |bytes: &[u8]| Some(bytes.iter().map(|byte| char::from(*byte)).collect());
        assert_eq!(read_text(&noise, false, &old), None);
    }

    #[test]
    fn lines_are_ready_to_be_shown() {
        let lines = |text: &str| read(text.as_bytes()).unwrap().0;
        assert_eq!(lines(""), [""; 0]);
        assert_eq!(lines("\n"), [""]);
        assert_eq!(lines("a\rb\r\n\nc\n"), ["a", "b", "", "c"]);
        assert_eq!(lines("\tx\nab\ty"), ["    x", "ab  y"]);
        // A name that would look like `exe.txt`.
        assert_eq!(lines("a\u{202e}txt.exe"), ["a\u{fffd}txt.exe"]);
        assert_eq!(lines("\x1b[1mbold"), ["\u{fffd}[1mbold"]);

        let long = "ệ".repeat(LONGEST_LINE);
        assert_eq!(lines(&long), [&*long]);
        let cut = lines(&format!("{long}xyz\nnext"));
        assert_eq!(cut, [format!("{long}…"), "next".to_owned()]);
    }
}
