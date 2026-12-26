use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fm_engine::{Movie, Picture, PreviewError, PreviewSource, Stop};

use crate::Gate;
use crate::movie::movie;

type Content = (Vec<u8>, Option<Gate>);

/// Files with made-up content for a preview. Remembers which ones were read.
#[derive(Debug, Default)]
pub struct FakePreview {
    files: Mutex<HashMap<PathBuf, Content>>,
    reads: Mutex<Vec<PathBuf>>,
    drawn: Mutex<Vec<(u32, u32)>>,
    movies: Arc<AtomicUsize>,
}

impl FakePreview {
    pub fn set(&self, path: impl AsRef<Path>, content: impl AsRef<[u8]>) {
        let content = (content.as_ref().to_vec(), None);
        let path = path.as_ref().to_owned();
        self.files.lock().unwrap().insert(path, content);
    }

    /// Reading this file waits at `gate`, and does not notice when nobody wants it.
    pub fn set_behind(&self, path: impl AsRef<Path>, content: impl AsRef<[u8]>, gate: &Gate) {
        let content = (content.as_ref().to_vec(), Some(gate.clone()));
        let path = path.as_ref().to_owned();
        self.files.lock().unwrap().insert(path, content);
    }

    /// A movie of this length, with sound.
    pub fn set_movie(&self, path: impl AsRef<Path>, length: Duration) {
        let mut content = b"RIFF\0\0\0\0AVI ".to_vec();
        content.extend(u32::try_from(length.as_millis()).unwrap().to_le_bytes());
        self.set(path, content);
    }

    /// How many movies are open right now.
    pub fn open_movies(&self) -> usize {
        self.movies.load(Ordering::SeqCst)
    }

    pub fn remove(&self, path: impl AsRef<Path>) {
        self.files.lock().unwrap().remove(path.as_ref());
    }

    /// Every file read so far, in order.
    pub fn reads(&self) -> Vec<PathBuf> {
        self.reads.lock().unwrap().clone()
    }

    /// The room that each picture so far was to fit, in order.
    pub fn drawn(&self) -> Vec<(u32, u32)> {
        self.drawn.lock().unwrap().clone()
    }
}

impl PreviewSource for FakePreview {
    /// One without a length is of a kind that nobody knows.
    fn movie(&self, path: &Path, _: (u32, u32), _: &Stop) -> Result<Movie, PreviewError> {
        let files = self.files.lock().unwrap();
        let (content, _) = files.get(path).ok_or(PreviewError::NotFound)?;
        let length = content.get(12..16).ok_or(PreviewError::NoDecoder)?;
        let length = u32::from_le_bytes(length.try_into().unwrap());
        let length = Duration::from_millis(length.into());
        Ok(movie(length, &self.movies))
    }

    fn read(&self, path: &Path, limit: u64, stop: &Stop) -> Result<Vec<u8>, PreviewError> {
        self.reads.lock().unwrap().push(path.to_owned());
        let file = self.files.lock().unwrap().get(path).cloned();
        let (mut content, gate) = file.ok_or(PreviewError::NotFound)?;
        if let Some(gate) = gate {
            gate.pass();
        }
        if stop.is_stopped() {
            return Err(PreviewError::Stopped);
        }
        content.truncate(usize::try_from(limit).unwrap());
        Ok(content)
    }

    fn system_text(&self, bytes: &[u8]) -> Option<String> {
        Some(bytes.iter().map(|&byte| char::from(byte)).collect())
    }

    /// Every picture is one gray pixel, and every PDF has three pages.
    fn picture(
        &self,
        bytes: Vec<u8>,
        within: (u32, u32),
        stop: &Stop,
    ) -> Result<Picture, PreviewError> {
        self.drawn.lock().unwrap().push(within);
        if stop.is_stopped() {
            return Err(PreviewError::Stopped);
        }
        Ok(Picture {
            width: 1,
            height: 1,
            original: (400, 300),
            pages: bytes.starts_with(b"%PDF-").then_some(3),
            bgra: vec![128; 4],
        })
    }
}
