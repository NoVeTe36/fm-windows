use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use fm_core::{TextFile, is_pdf, movie_kind, picture_kind, read_text};
use thiserror::Error;

use crate::{Frame, Movie, MovieFacts, Part, Stop};

/// Why there is no preview of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum PreviewError {
    #[error("it no longer exists")]
    NotFound,
    #[error("access denied")]
    AccessDenied,
    #[error("another program keeps it to itself")]
    InUse,
    #[error("its content is kept online only")]
    OnlineOnly,
    #[error("it is too large")]
    TooLarge,
    #[error("its content is damaged")]
    Damaged,
    #[error("it took too long")]
    TooSlow,
    #[error("it needs a password")]
    Locked,
    #[error("there is no preview for this")]
    NotSupported,
    #[error("the system cannot decode this movie")]
    NoDecoder,
    #[error("nobody wants it any more")]
    Stopped,
    #[error("the system reported error {code}")]
    Other { code: u32 },
}

/// A picture as rows of pixels from the top, each blue, green, red and opacity.
///
/// The colors are not multiplied by the opacity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Width and height before it was made to fit.
    pub original: (u32, u32),
    /// For the first page of a document, how many pages that has.
    pub pages: Option<u32>,
    pub bgra: Vec<u8>,
}

/// Reads files for a preview, without getting in the way of other programs.
pub trait PreviewSource: Send + Sync {
    /// Reads up to `limit` bytes from the start of a file. Never makes the system fetch a
    /// file that is kept online.
    ///
    /// # Errors
    ///
    /// Fails with [`PreviewError::OnlineOnly`] for such a file, with
    /// [`PreviewError::NotSupported`] for a link or folder, and with
    /// [`PreviewError::Stopped`] soon after `stop`.
    fn read(&self, path: &Path, limit: u64, stop: &Stop) -> Result<Vec<u8>, PreviewError>;

    /// Decodes text in the code page that programs without Unicode use here.
    fn system_text(&self, bytes: &[u8]) -> Option<String>;

    /// Decodes a picture from the content of its file, or draws the first page of a PDF, no
    /// larger than `within`. Whatever is in `bytes`, it can do no harm.
    ///
    /// # Errors
    ///
    /// Fails when the file is damaged, too large, locked or of an unknown kind, when it takes
    /// too long, and with [`PreviewError::Stopped`] soon after `stop`.
    fn picture(
        &self,
        bytes: Vec<u8>,
        within: (u32, u32),
        stop: &Stop,
    ) -> Result<Picture, PreviewError>;

    /// Opens a movie that is no larger than `within`. Whatever is in the file, it can do no
    /// harm. Never makes the system fetch a file that is kept online.
    ///
    /// # Errors
    ///
    /// As for a picture and for [`PreviewSource::read`]. A kind of movie that the system
    /// cannot take apart is [`PreviewError::NoDecoder`].
    fn movie(&self, path: &Path, within: (u32, u32), stop: &Stop) -> Result<Movie, PreviewError>;
}

/// How much of a text file is read. It is also what is looked at to tell what a file is.
const MOST_TEXT: u64 = 1024 * 1024;

const LARGEST_PICTURE: u64 = 64 * 1024 * 1024;

/// How long a reader may take to notice that nobody wants its file any more. After that
/// another one takes its place, since a server that is gone can hold it for a minute.
const PATIENCE: Duration = Duration::from_millis(250);

/// Readers that may hang at the same time. With more, the next preview has to wait.
const MOST_LOST: usize = 8;

/// The content of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Preview {
    Text(TextFile),
    Picture(Picture),
    /// Its first picture, and what is known of it. It takes a [`crate::Player`] to play.
    Movie(MovieFacts, Frame),
}

/// The answer to the request with this number.
pub type Previewed = (u64, Result<Preview, PreviewError>);

/// Reads one file at a time on a thread of its own: the one that was asked for last.
pub struct Previews {
    pub ready: Receiver<Previewed>,
    desk: Arc<Desk>,
}

struct Request {
    number: u64,
    path: PathBuf,
    /// In pixels.
    within: (u32, u32),
    stop: Arc<Stop>,
}

struct Desk {
    state: Mutex<State>,
    changed: Condvar,
    source: Arc<dyn PreviewSource>,
    ready: Sender<Previewed>,
}

#[derive(Default)]
struct State {
    /// Counts the requests.
    last: u64,
    next: Option<Request>,
    current: Option<Current>,
    /// How many readers hang.
    lost: usize,
    is_over: bool,
}

/// What is being read.
struct Current {
    number: u64,
    stop: Arc<Stop>,
    stopped_at: Option<Instant>,
}

impl State {
    fn stop(&mut self) -> Option<Arc<Stop>> {
        self.next = None;
        let current = self.current.as_mut()?;
        current.stopped_at.get_or_insert_with(Instant::now);
        Some(Arc::clone(&current.stop))
    }
}

impl Drop for Previews {
    fn drop(&mut self) {
        self.desk.lock().is_over = true;
        self.stop();
    }
}

impl Previews {
    pub fn new(source: Arc<dyn PreviewSource>) -> Self {
        let (sender, ready) = async_channel::unbounded();
        let desk = Arc::new(Desk {
            state: Mutex::default(),
            changed: Condvar::new(),
            source,
            ready: sender,
        });
        // One reads, and the other steps in when that hangs.
        for _ in 0..2 {
            Desk::hire(&desk);
        }
        Self { ready, desk }
    }

    /// Asks for a file in place of the one before, and gives the number of the request.
    /// Pictures are made to fit `within`.
    pub fn show(&self, path: PathBuf, within: (u32, u32)) -> u64 {
        let mut state = self.desk.lock();
        let before = state.stop();
        state.last += 1;
        let number = state.last;
        state.next = Some(Request {
            number,
            path,
            within,
            stop: Arc::default(),
        });
        drop(state);
        self.wake(before);
        number
    }

    /// Nothing is wanted any more.
    pub fn stop(&self) {
        let before = self.desk.lock().stop();
        self.wake(before);
    }

    fn wake(&self, before: Option<Arc<Stop>>) {
        if let Some(before) = before {
            before.stop();
        }
        self.desk.changed.notify_all();
    }
}

impl Desk {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a reader. Without the thread, the facts about a file are all there is.
    fn hire(desk: &Arc<Self>) {
        let desk = Arc::clone(desk);
        let _ = thread::Builder::new()
            .name("preview".to_owned())
            .spawn(move || {
                while let Some(request) = Self::take(&desk) {
                    let content = load(&*desk.source, &request);
                    if !desk.finish(request.number, content) {
                        return;
                    }
                }
            });
    }

    /// Waits for something to read, or gives nothing when it is all over.
    fn take(desk: &Arc<Self>) -> Option<Request> {
        let mut state = desk.lock();
        loop {
            if state.is_over {
                return None;
            }
            let stopped_at = match (&state.next, &state.current) {
                (None, _) => None,
                (Some(_), None) => break,
                (Some(_), Some(current)) => current.stopped_at,
            };
            let waited = stopped_at.map(|stopped_at| stopped_at.elapsed());
            state = match waited {
                Some(waited) if state.lost < MOST_LOST => {
                    if waited >= PATIENCE {
                        state.lost += 1;
                        Self::hire(desk);
                        break;
                    }
                    let rest = desk.changed.wait_timeout(state, PATIENCE - waited);
                    rest.unwrap_or_else(PoisonError::into_inner).0
                }
                _ => {
                    let waiting = desk.changed.wait(state);
                    waiting.unwrap_or_else(PoisonError::into_inner)
                }
            };
        }
        let request = state.next.take()?;
        state.current = Some(Current {
            number: request.number,
            stop: Arc::clone(&request.stop),
            stopped_at: None,
        });
        Some(request)
    }

    /// Hands out what was read, unless nobody wants it any more. Says whether this reader
    /// goes on; if not, another one has its place.
    fn finish(&self, number: u64, content: Result<Preview, PreviewError>) -> bool {
        let mut state = self.lock();
        let is_current = |current: &Current| current.number == number;
        let has_place = state.current.as_ref().is_some_and(is_current);
        if has_place {
            let current = state.current.take();
            if current.is_some_and(|current| current.stopped_at.is_none()) {
                // Fails only when nobody listens.
                let _ = self.ready.try_send((number, content));
            }
        } else {
            state.lost -= 1;
        }
        drop(state);
        self.changed.notify_all();
        has_place
    }
}

fn load(source: &dyn PreviewSource, request: &Request) -> Result<Preview, PreviewError> {
    let Request {
        path, within, stop, ..
    } = request;
    // One more, to see whether that was all.
    let mut bytes = source.read(path, MOST_TEXT + 1, stop)?;
    let is_cut = bytes.len() as u64 > MOST_TEXT;
    if picture_kind(&bytes).is_none() && movie_kind(&bytes).is_some() {
        let mut movie = source.movie(path, *within, stop)?;
        // Dropping the rest lets go of the file, so that it is in nobody's way.
        return loop {
            match movie.parts.next()? {
                (_, Part::Frame(frame)) => break Ok(Preview::Movie(movie.facts, frame)),
                (_, Part::Sound { .. }) => {}
                (_, Part::End) => break Err(PreviewError::Damaged),
            }
        };
    }
    if picture_kind(&bytes).is_none() && !is_pdf(&bytes) {
        bytes.truncate(MOST_TEXT as usize);
        let text = read_text(&bytes, is_cut, &|bytes| source.system_text(bytes));
        return text.map(Preview::Text).ok_or(PreviewError::NotSupported);
    }
    if is_cut {
        bytes = source.read(path, LARGEST_PICTURE + 1, stop)?;
        if bytes.len() as u64 > LARGEST_PICTURE {
            return Err(PreviewError::TooLarge);
        }
    }
    source.picture(bytes, *within, stop).map(Preview::Picture)
}
