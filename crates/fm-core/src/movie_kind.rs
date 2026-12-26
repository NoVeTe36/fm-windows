/// The kinds of files with moving pictures, by what they are wrapped in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MovieKind {
    /// Also MOV, M4V and 3GP, which are built the same way.
    Mp4,
    Avi,
    Wmv,
    /// Also WebM.
    Matroska,
}

/// What a movie is by its first bytes. The name of the file may say anything.
pub fn movie_kind(bytes: &[u8]) -> Option<MovieKind> {
    let has = |at: usize, wanted: &[u8]| bytes.get(at..at + wanted.len()) == Some(wanted);
    let is_mp4 = || {
        // Pictures of phones are wrapped like this too, and so is sound alone.
        let is_other = [
            &b"heic"[..],
            b"heix",
            b"mif1",
            b"msf1",
            b"avif",
            b"heim",
            b"heis",
            b"hevc",
            b"hevx",
            b"avis",
            b"crx ",
            b"M4A ",
            b"M4B ",
        ]
        .iter()
        .any(|kind| has(8, kind));
        // Old ones from cameras begin with one of the others, after a length that is small.
        (has(4, b"ftyp") && !is_other)
            || (has(0, b"\0\0")
                && [b"moov", b"mdat", b"wide", b"free", b"skip"]
                    .iter()
                    .any(|part| has(4, &part[..])))
    };
    Some(match bytes {
        _ if is_mp4() => MovieKind::Mp4,
        _ if has(0, b"RIFF") && has(8, b"AVI ") => MovieKind::Avi,
        _ if has(0, b"\x30\x26\xb2\x75\x8e\x66\xcf\x11") => MovieKind::Wmv,
        _ if has(0, b"\x1a\x45\xdf\xa3") => MovieKind::Matroska,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movies_are_known_by_their_first_bytes() {
        for (bytes, kind) in [
            (&b"\0\0\0\x20ftypisom"[..], MovieKind::Mp4),
            (b"\0\0\0\x14ftypqt  ", MovieKind::Mp4),
            (b"\0\0\0\x08wide\0\0", MovieKind::Mp4),
            (b"RIFF\x10\x20\0\0AVI LIST", MovieKind::Avi),
            (b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6", MovieKind::Wmv),
            (b"\x1a\x45\xdf\xa3\x01", MovieKind::Matroska),
        ] {
            assert_eq!(movie_kind(bytes), Some(kind), "{bytes:?}");
        }
        for bytes in [
            &b"\0\0\0\x20ftypheic"[..],
            b"\0\0\0\x20ftypM4A ",
            b"the free text",
            b"RIFF\x10\x20\0\0WAVEfmt ",
            b"RIFF",
            b"",
        ] {
            assert_eq!(movie_kind(bytes), None, "{bytes:?}");
        }
    }
}
