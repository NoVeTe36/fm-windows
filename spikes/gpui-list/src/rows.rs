//! Made-up directory entries: enough to draw, nothing read from disk.

const WORDS: [&str; 12] = [
    "report",
    "invoice",
    "holiday",
    "Ảnh cưới",
    "backup",
    "Báo cáo",
    "meeting",
    "draft",
    "Tài liệu",
    "scan",
    "budget",
    "notes",
];
const EXTENSIONS: [&str; 8] = ["txt", "pdf", "docx", "jpg", "png", "xlsx", "zip", "rs"];

/// Entries stored as columns; all names share one UTF-16 buffer.
pub struct Rows {
    names: Vec<u16>,
    /// Name `ix` is `names[ends[ix - 1]..ends[ix]]`.
    ends: Vec<u32>,
    sizes: Vec<u64>,
    /// Days since 2020-01-01.
    days: Vec<u16>,
}

impl Rows {
    pub fn generate(count: usize, seed: u64) -> Self {
        let mut state = seed;
        let mut next = move || {
            // SplitMix64
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let z = (state ^ (state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let mut rows = Self {
            names: Vec::new(),
            ends: Vec::with_capacity(count),
            sizes: Vec::with_capacity(count),
            days: Vec::with_capacity(count),
        };
        for ix in 0..count {
            let random = next();
            let word = WORDS[random as usize % WORDS.len()];
            let extension = EXTENSIONS[(random >> 16) as usize % EXTENSIONS.len()];
            rows.names.extend(word.encode_utf16());
            if ix == 7 {
                // NTFS allows this lone surrogate; Unicode does not.
                rows.names.push(0xD800);
            }
            rows.names
                .extend(format!(" {ix:06}.{extension}").encode_utf16());
            rows.ends.push(rows.names.len() as u32);
            rows.sizes.push(next() >> 34);
            rows.days.push((next() % 2500) as u16);
        }
        rows
    }

    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn name(&self, ix: usize) -> &[u16] {
        let start = if ix == 0 { 0 } else { self.ends[ix - 1] };
        &self.names[start as usize..self.ends[ix] as usize]
    }

    /// For the screen only: what is not Unicode becomes U+FFFD.
    pub fn display_name(&self, ix: usize) -> String {
        String::from_utf16_lossy(self.name(ix))
    }

    pub fn display_kind(&self, ix: usize) -> String {
        let name = self.display_name(ix);
        name.rsplit_once('.')
            .map_or(String::new(), |(_, extension)| extension.to_uppercase())
    }

    pub fn display_size(&self, ix: usize) -> String {
        format!("{} KB", self.sizes[ix].div_ceil(1024))
    }

    pub fn display_date(&self, ix: usize) -> String {
        // 28-day months: made-up dates only need to look like dates.
        let days = u32::from(self.days[ix]);
        format!(
            "{:02}/{:02}/{}",
            days % 28 + 1,
            days / 28 % 12 + 1,
            2020 + days / 336
        )
    }

    /// Rows whose name contains `needle`, whatever its case, in order.
    pub fn filter(&self, needle: &str) -> Vec<u32> {
        let needle = needle.to_lowercase();
        (0..self.len() as u32)
            .filter(|&ix| {
                self.display_name(ix as usize)
                    .to_lowercase()
                    .contains(&needle)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_seed_gives_the_same_rows() {
        let names = |seed| {
            let rows = Rows::generate(500, seed);
            (0..rows.len())
                .map(|ix| rows.display_name(ix))
                .collect::<Vec<_>>()
        };
        assert_eq!(names(1), names(1));
        assert_ne!(names(1), names(2));
    }

    #[test]
    fn makes_as_many_rows_as_asked() {
        assert_eq!(Rows::generate(100_000, 1).len(), 100_000);
    }

    #[test]
    fn a_name_that_is_not_unicode_still_displays() {
        let rows = Rows::generate(100_000, 1);
        assert!(rows.name(7).contains(&0xD800));
        assert!(rows.display_name(7).contains('\u{FFFD}'));
    }

    #[test]
    fn filter_ignores_case_and_keeps_order() {
        let rows = Rows::generate(1_000, 1);
        let matches = rows.filter("PDF");
        assert!(!matches.is_empty() && matches.len() < 1_000);
        assert!(matches.is_sorted());
        for &ix in &matches {
            assert!(
                rows.display_name(ix as usize)
                    .to_lowercase()
                    .contains("pdf")
            );
        }
        assert_eq!(rows.filter("").len(), 1_000);
    }
}
