//! Which files are pictures, or have pages that can be drawn as one.

/// The kinds of pictures that can be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureKind {
    Png,
    Jpeg,
    Gif,
    Bmp,
    Tiff,
    Ico,
    Webp,
    Heif,
}

/// What a picture is by its first bytes. The name of the file may say anything.
pub fn picture_kind(bytes: &[u8]) -> Option<PictureKind> {
    let has = |at: usize, wanted: &[u8]| bytes.get(at..at + wanted.len()) == Some(wanted);
    // "BM" alone could be the beginning of a word. The size of the next header is behind it.
    let is_bmp = || {
        has(0, b"BM")
            && [12, 40, 52, 56, 64, 108, 124]
                .iter()
                .any(|size| has(14, &u32::to_le_bytes(*size)))
    };
    let is_heif = || {
        has(4, b"ftyp")
            && [b"heic", b"heix", b"mif1"]
                .iter()
                .any(|kind| has(8, &kind[..]))
    };
    Some(match bytes {
        _ if has(0, b"\x89PNG\r\n\x1a\n") => PictureKind::Png,
        _ if has(0, b"\xff\xd8\xff") => PictureKind::Jpeg,
        _ if has(0, b"GIF8") => PictureKind::Gif,
        _ if is_bmp() => PictureKind::Bmp,
        _ if has(0, b"II*\0") || has(0, b"MM\0*") => PictureKind::Tiff,
        _ if has(0, b"\0\0\x01\0") => PictureKind::Ico,
        _ if has(0, b"RIFF") && has(8, b"WEBP") => PictureKind::Webp,
        _ if is_heif() => PictureKind::Heif,
        _ => return None,
    })
}

/// Whether a file is a PDF by its first bytes.
pub fn is_pdf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_not_pictures() {
        assert_eq!(picture_kind(b"BMW and other makers of cars"), None);
        assert_eq!(picture_kind(b"RIFF raff"), None);
        assert_eq!(picture_kind(b""), None);
        assert_eq!(picture_kind(b"\x89PNG"), None);
        assert_eq!(picture_kind(b"%PDF-1.7"), None);
        assert!(is_pdf(b"%PDF-1.7"));
        assert!(!is_pdf(b"%PDF is a kind of file"));
        assert!(!is_pdf(b"%PD"));
    }

    #[test]
    fn pictures_are_known_by_their_first_bytes() {
        let bmp = [&b"BM"[..], &[0; 12], &40_u32.to_le_bytes()].concat();
        assert_eq!(picture_kind(&bmp), Some(PictureKind::Bmp));
        assert_eq!(picture_kind(b"GIF89a"), Some(PictureKind::Gif));
        let webp = b"RIFF\x10\0\0\0WEBPVP8 ";
        assert_eq!(picture_kind(webp), Some(PictureKind::Webp));
        let heic = b"\0\0\0\x18ftypheic";
        assert_eq!(picture_kind(heic), Some(PictureKind::Heif));
    }
}
