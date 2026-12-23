use std::sync::LazyLock;

use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};

/// The text a person types to narrow a list down to matching names.
///
/// Typing without accents ignores accents in names; typing any accent asks for exactly
/// what was typed. Case never matters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Folded the same way as the names it is compared with.
    needle: String,
    accents_matter: bool,
}

impl Filter {
    pub fn new(text: &str) -> Self {
        let accents_matter = DecomposingNormalizerBorrowed::new_nfd()
            .normalize_iter(text.chars())
            .any(|c| is_accent(c) || without_stroke(c) != c);
        let mut needle = String::new();
        fold(text.chars(), accents_matter, &mut needle);
        Self {
            needle,
            accents_matter,
        }
    }

    /// Whether every name matches.
    pub fn is_empty(&self) -> bool {
        self.needle.is_empty()
    }

    /// Whether `name` contains the typed text.
    pub fn matches(&self, name: &[u16]) -> bool {
        self.matches_using(name, &mut String::new())
    }

    /// As [`Filter::matches`], reusing `buffer` from one name to the next.
    pub(crate) fn matches_using(&self, name: &[u16], buffer: &mut String) -> bool {
        if self.is_empty() {
            return true;
        }
        self.fold_name(name, buffer);
        buffer.contains(&self.needle)
    }

    /// Whether `name` starts with the typed text. Looks no further into the name than needed.
    pub fn starts(&self, name: &[u16]) -> bool {
        let table = self.table();
        let is_known = |unit: Option<u16>| unit.is_none_or(|unit| table.letter(unit).is_some());
        let mut units = name.iter().copied();
        let mut next = units.next();
        for wanted in self.needle.chars() {
            let Some(unit) = next else {
                return false;
            };
            next = units.next();
            match table.letter(unit) {
                Some(letter) if letter == wanted => {}
                // Without accents, nothing behind a letter can turn it into another one.
                Some(_) if !self.accents_matter || is_known(next) => return false,
                _ => return self.starts_slowly(name),
            }
        }
        // An accent of its own may still belong to the last letter.
        is_known(next) || self.starts_slowly(name)
    }

    fn starts_slowly(&self, name: &[u16]) -> bool {
        // Enough for every typed letter with its accents, and a few more.
        let len = name.len().min(self.needle.len() * 4 + 16);
        let mut start = String::new();
        fold(decode(&name[..len]), self.accents_matter, &mut start);
        start.starts_with(&self.needle)
    }

    fn table(&self) -> &'static LatinTable {
        if self.accents_matter {
            &CASE_FOLDED
        } else {
            &BARE
        }
    }

    fn fold_name(&self, name: &[u16], buffer: &mut String) {
        buffer.clear();
        if self.table().fold(name, buffer) {
            return;
        }
        buffer.clear();
        fold(decode(name), self.accents_matter, buffer);
    }
}

static CASE_FOLDED: LazyLock<LatinTable> = LazyLock::new(|| LatinTable::new(true));
static BARE: LazyLock<LatinTable> = LazyLock::new(|| LatinTable::new(false));

/// Answers of [`fold`] for single letters of European languages and Vietnamese, which
/// makes filtering such names several times faster.
struct LatinTable {
    basic: [Option<char>; 0x300],
    additional: [Option<char>; 0x100],
}

impl LatinTable {
    const ADDITIONAL_START: u16 = 0x1E00;

    fn new(accents_matter: bool) -> Self {
        let folded = |unit: usize| {
            let mut out = String::new();
            fold(
                char::from_u32(unit as u32).into_iter(),
                accents_matter,
                &mut out,
            );
            let mut chars = out.chars();
            chars.next().filter(|_| chars.next().is_none())
        };
        Self {
            basic: std::array::from_fn(folded),
            additional: std::array::from_fn(|ix| folded(ix + usize::from(Self::ADDITIONAL_START))),
        }
    }

    /// Folds a whole name, or gives up when any of it is not a letter in the table.
    ///
    /// Letters fold one by one here. That is safe because the table holds no combining
    /// marks, so neighbours cannot change each other.
    fn fold(&self, name: &[u16], out: &mut String) -> bool {
        for &unit in name {
            let Some(letter) = self.letter(unit) else {
                return false;
            };
            out.push(letter);
        }
        true
    }

    fn letter(&self, unit: u16) -> Option<char> {
        if unit < 0x300 {
            return self.basic[usize::from(unit)];
        }
        let ix = unit.checked_sub(Self::ADDITIONAL_START)?;
        self.additional.get(usize::from(ix)).copied().flatten()
    }
}

fn decode(name: &[u16]) -> impl Iterator<Item = char> {
    char::decode_utf16(name.iter().copied()).map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
}

fn fold(chars: impl Iterator<Item = char>, accents_matter: bool, out: &mut String) {
    if accents_matter {
        let composed = ComposingNormalizerBorrowed::new_nfc().normalize_iter(chars);
        out.extend(composed.flat_map(char::to_lowercase));
    } else {
        let decomposed = DecomposingNormalizerBorrowed::new_nfd().normalize_iter(chars);
        let bare = decomposed.filter(|&c| !is_accent(c)).map(without_stroke);
        out.extend(bare.flat_map(char::to_lowercase));
    }
}

fn is_accent(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36F}')
}

/// Unicode treats đ as a letter of its own, but people type it as d.
fn without_stroke(c: char) -> char {
    match c {
        'đ' => 'd',
        'Đ' => 'D',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(typed: &str, name: &str) -> bool {
        let name: Vec<u16> = name.encode_utf16().collect();
        Filter::new(typed).matches(&name)
    }

    #[test]
    fn typing_without_accents_finds_names_with_them() {
        assert!(matches("tieng viet", "Tiếng Việt.txt"));
        assert!(matches("dong", "Đồng.txt"));
        assert!(matches("DONG", "đồng.txt"));
        assert!(matches("viet", "Vie\u{323}\u{302}t.txt"));
        assert!(!matches("viett", "Việt.txt"));
    }

    #[test]
    fn typing_accents_asks_for_exactly_those() {
        assert!(matches("việt", "Vie\u{323}\u{302}t.txt"));
        assert!(matches("vie\u{323}\u{302}t", "VIỆT.txt"));
        assert!(matches("ĐỒNG", "đồng.txt"));
        assert!(!matches("viết", "Việt.txt"));
        assert!(!matches("việt", "viet.txt"));
        assert!(!matches("đong", "dong.txt"));
    }

    #[test]
    fn plain_names_ignore_case_only() {
        assert!(matches("READ", "readme.md"));
        assert!(matches(".md", "readme.md"));
        assert!(!matches("readme.md2", "readme.md"));
        assert!(!matches("x", ""));
    }

    #[test]
    fn other_scripts_match_as_they_are() {
        assert!(matches("がく", "かか\u{3099}く.txt"));
        assert!(!matches("がく", "かく.txt"));
        assert!(matches("отч", "ОТЧЁТ.docx"));
    }

    #[test]
    fn starts_looks_at_the_beginning_only() {
        let starts = |typed: &str, name: &str| {
            let name: Vec<u16> = name.encode_utf16().collect();
            Filter::new(typed).starts(&name)
        };
        assert!(starts("ti", "Tiếng Việt"));
        assert!(!starts("viet", "Tiếng Việt"));
        assert!(starts("đ", "Đồng"));
        assert!(!starts("đ", "Dong"));
        assert!(!starts("dong", "do"));
    }

    #[test]
    fn starts_agrees_with_folding_the_whole_name() {
        let names = [
            "Việt Nam",
            "Vie\u{323}\u{302}t Nam",
            "e\u{302}",
            "e",
            "ê\u{323}m",
            "Đồng",
            "Đo\u{302}\u{300}ng",
            "がく",
            "か\u{3099}く",
            "",
            &"e\u{323}\u{302}".repeat(40),
        ];
        let typed = [
            "v", "vie", "viê", "việt", "viet n", "e", "ê", "ẹ", "ệ", "đ", "do", "đo", "đồ", "か",
            "が", "", "x",
        ];
        for typed in typed
            .map(str::to_owned)
            .into_iter()
            .chain(["e".repeat(40), "ệ".repeat(40)])
        {
            let filter = Filter::new(&typed);
            for name in names {
                let units: Vec<u16> = name.encode_utf16().collect();
                let mut whole = String::new();
                filter.fold_name(&units, &mut whole);
                let expected = whole.starts_with(&filter.needle);
                assert_eq!(filter.starts(&units), expected, "{typed} in {name}");
            }
        }
    }

    #[test]
    fn the_table_agrees_with_full_folding() {
        for accents_matter in [false, true] {
            let table = LatinTable::new(accents_matter);
            for unit in (0..0x300).chain(0x1E00..0x1F00_u16) {
                let (mut quick, mut full) = (String::new(), String::new());
                if table.fold(&[unit], &mut quick) {
                    fold(
                        char::from_u32(unit.into()).into_iter(),
                        accents_matter,
                        &mut full,
                    );
                    assert_eq!(quick, full, "{unit:#x}");
                }
            }
        }
        let mut out = String::new();
        assert!(!LatinTable::new(true).fold(&[0x65, 0x301], &mut out));
    }

    #[test]
    fn an_empty_filter_matches_every_name() {
        assert!(Filter::new("").matches(&[0xD800]));
        assert!(Filter::new("").is_empty());
        assert!(!Filter::new("a").matches(&[0xD800]));
        assert!(Filter::new("a").matches(&[0xD800, 97]));
    }
}
