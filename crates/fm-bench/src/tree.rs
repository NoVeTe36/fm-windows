//! A folder with many empty files, the same ones for the same seed.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;

#[derive(Debug, thiserror::Error)]
pub enum TreeError {
    #[error("{0} is not empty, so nothing was written")]
    NotEmpty(PathBuf),
    #[error("cannot write into {path}")]
    Io { path: PathBuf, source: io::Error },
}

const SUBJECTS: [&str; 10] = [
    "Báo cáo tài chính",
    "báo cáo tuần",
    "Hợp đồng số",
    "Ảnh gia đình",
    "Tiếng Việt",
    "invoice",
    "IMG_",
    "meeting notes",
    "Đề xuất dự án",
    "backup",
];
const EXTENSIONS: [&str; 8] = ["docx", "xlsx", "pdf", "jpg", "txt", "zip", "png", "mp4"];

/// `count` different file names, in no particular order.
pub fn names(count: u32, seed: u64) -> impl Iterator<Item = String> {
    let mut state = seed;
    (0..count).map(move |ix| {
        let random = next_random(&mut state);
        let subject = SUBJECTS[(random % 10) as usize];
        let extension = EXTENSIONS[(random >> 8) as usize % EXTENSIONS.len()];
        // The two numbers put the names out of order and keep them apart.
        format!("{subject} {} ({ix}).{extension}", (random >> 16) % 1000)
    })
}

/// SplitMix64: small, fast and the same everywhere, which is all that is needed here.
pub(crate) fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Fills `folder` with empty files.
///
/// # Errors
///
/// Refuses a folder that already holds anything, and passes on what the system reports.
pub fn create(folder: &Path, count: u32, seed: u64) -> Result<(), TreeError> {
    let io_error = |source| TreeError::Io {
        path: folder.to_owned(),
        source,
    };
    fs::create_dir_all(folder).map_err(io_error)?;
    if fs::read_dir(folder).map_err(io_error)?.next().is_some() {
        return Err(TreeError::NotEmpty(folder.to_owned()));
    }
    let names: Vec<_> = names(count, seed).collect();
    thread::scope(|scope| {
        let workers: Vec<_> = names
            .chunks(names.len().div_ceil(4).max(1))
            .map(|names| {
                scope.spawn(|| {
                    names
                        .iter()
                        .try_for_each(|name| File::create_new(folder.join(name)).map(drop))
                })
            })
            .collect();
        workers.into_iter().try_for_each(|worker| {
            worker
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("a writer stopped")))
        })
    })
    .map_err(io_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_same_seed_gives_the_same_names() {
        let first: Vec<_> = names(500, 1).collect();
        assert_eq!(first, names(500, 1).collect::<Vec<_>>());
        assert_ne!(first, names(500, 2).collect::<Vec<_>>());
    }

    #[test]
    fn names_differ_even_without_case() {
        let unique: HashSet<_> = names(10_000, 1).map(|name| name.to_lowercase()).collect();
        assert_eq!(unique.len(), 10_000);
    }

    #[test]
    fn some_names_answer_the_filter_that_is_measured() {
        let hits = names(1000, 1).filter(|name| name.to_lowercase().contains("báo cáo"));
        assert!((1..1000).contains(&hits.count()));
    }
}
