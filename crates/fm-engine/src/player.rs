//! Shows the pictures of a movie at their times, with the sound beside them.
//!
//! One thread takes the parts as they come, and another opens the movie, leads it to other
//! places and has the sound begin and end. So nobody who looks at a movie has to wait.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::{
    Frame, Jumper, MovieFacts, MovieParts, Part, PreviewError, PreviewSource, SoundFormat, Stop,
};

/// Pictures that wait for their time. Each can be as large as 4 MB.
const MOST_FRAMES: usize = 5;

/// How much sound waits for its time.
const MOST_SOUND: Duration = Duration::from_secs(2);

/// More sound than this is of no use, even when no picture comes with it.
const TOO_MUCH_SOUND: Duration = Duration::from_secs(10);
const TOO_MANY_PIECES: usize = 2000;

/// A movie can end this long before its stated length because its last picture stays. If
/// more is missing, the file is cut off.
const LONG_LAST: Duration = Duration::from_secs(10);

/// Sound that is no further from the pictures than this stays as it is. Nobody notices, but
/// a gap would be heard.
const CLOSE: Duration = Duration::from_millis(40);

/// When pictures come later than this, everything waits for them.
const LATE: Duration = Duration::from_millis(500);

/// Plays sound.
pub trait SoundOutput: Send + Sync {
    /// Takes sound from `source` on another thread, until what it returns is dropped.
    /// Without any way to play sound, nothing takes it.
    fn play(&self, format: SoundFormat, source: Arc<dyn SoundSource>) -> Box<dyn Send>;
}

/// Where sound comes from.
pub trait SoundSource: Send + Sync {
    /// Fills in all samples. The first one is heard after `after`.
    fn fill(&self, samples: &mut [f32], after: Duration);
}

/// What can be said about a movie that plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub at: Duration,
    /// Also while it waits for the first picture.
    pub is_playing: bool,
    pub is_muted: bool,
    /// It has played to its end and is closed. The last picture can still be taken.
    pub is_over: bool,
    /// Why it cannot go on.
    pub error: Option<PreviewError>,
}

/// Plays one movie. Everything here returns at once.
pub struct Player {
    shared: Arc<Shared>,
    stop: Arc<Stop>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    facts: Option<MovieFacts>,
    /// Where it was at `since`, or where it stands.
    at: Duration,
    since: Option<Instant>,
    wants_to_play: bool,
    is_muted: bool,
    /// How many jumps were asked for. Parts from before the last one are of no use.
    turn: u32,
    /// Something to show has come since the last jump.
    is_filled: bool,
    /// The next picture is to be shown at once, because it is the first after a jump.
    is_first: bool,
    frames: VecDeque<Frame>,
    sounds: VecDeque<Piece>,
    /// The time of the last picture that came, and when all that came is over.
    last: Duration,
    end: Duration,
    /// No more parts come.
    has_ended: bool,
    /// It has played to the end, and that was it.
    is_over: bool,
    error: Option<PreviewError>,
    is_closed: bool,
}

/// Sound that waits, with how many of its samples were used.
struct Piece {
    at: Duration,
    samples: Vec<f32>,
    used: usize,
}

/// How long so many samples are.
fn length_of(samples: usize, format: SoundFormat) -> Duration {
    let moments = samples as u64 / u64::from(format.channels.max(1));
    Duration::from_nanos(moments.saturating_mul(1_000_000_000) / u64::from(format.rate.max(1)))
}

/// How many samples there are in a time, for whole moments.
fn samples_in(time: Duration, format: SoundFormat) -> usize {
    let moments = time.as_nanos() * u128::from(format.rate) / 1_000_000_000;
    let samples = moments * u128::from(format.channels);
    usize::try_from(samples).unwrap_or(usize::MAX)
}

impl Piece {
    /// The time of its first unused sample.
    fn start(&self, format: SoundFormat) -> Duration {
        self.at + length_of(self.used, format)
    }

    fn rest(&self) -> &[f32] {
        self.samples.get(self.used..).unwrap_or_default()
    }
}

impl State {
    fn new(at: Duration, wants_to_play: bool, is_muted: bool) -> Self {
        Self {
            facts: None,
            at,
            since: None,
            wants_to_play,
            is_muted,
            turn: 0,
            is_filled: false,
            is_first: true,
            frames: VecDeque::new(),
            sounds: VecDeque::new(),
            last: Duration::ZERO,
            end: Duration::ZERO,
            has_ended: false,
            is_over: false,
            error: None,
            is_closed: false,
        }
    }

    fn position(&self, now: Instant) -> Duration {
        let since = self.since.map(|since| now.saturating_duration_since(since));
        self.at.saturating_add(since.unwrap_or_default())
    }

    /// As stated by the file, which may be wrong. Zero if unknown.
    fn length(&self) -> Duration {
        self.facts.map(|facts| facts.length).unwrap_or_default()
    }

    /// The position as the person should see it.
    fn shown_position(&self, now: Instant) -> Duration {
        let position = self.position(now);
        if self.length().is_zero() {
            position
        } else {
            position.min(self.length())
        }
    }

    /// When it is over, if all parts are there.
    fn end(&self) -> Duration {
        let missing = self.length().saturating_sub(self.end);
        if missing <= LONG_LAST {
            self.end.max(self.length())
        } else {
            self.end
        }
    }

    fn is_at_end(&self, now: Instant) -> bool {
        self.has_ended && self.position(now) >= self.end()
    }

    /// Lets the time run, or stand, as it should now.
    fn set_clock(&mut self, now: Instant) {
        let runs = self.wants_to_play && self.is_filled && self.error.is_none() && !self.is_over;
        if runs != self.since.is_some() {
            self.at = self.position(now);
            self.since = runs.then_some(now);
        }
    }

    /// Drops what is too late to be of use, and notices the end.
    fn settle(&mut self, now: Instant) {
        if self.since.is_none() {
            return;
        }
        let position = self.position(now);
        while self.frames.get(1).is_some_and(|next| next.at <= position) {
            self.frames.pop_front();
        }
        if let Some(format) = self.facts.and_then(|facts| facts.sound) {
            // Usually it is taken before. Without anyone to take it, it would pile up.
            let is_over =
                |piece: &Piece| piece.at + length_of(piece.samples.len(), format) + LATE < position;
            while self.sounds.front().is_some_and(is_over) {
                self.sounds.pop_front();
            }
        }
        if self.is_at_end(now) {
            self.is_over = true;
            self.wants_to_play = false;
            self.set_clock(now);
        }
    }

    fn jump(&mut self, to: Duration, now: Instant) {
        self.turn = self.turn.wrapping_add(1);
        self.frames.clear();
        self.sounds.clear();
        self.is_filled = false;
        self.is_first = true;
        self.has_ended = false;
        self.set_clock(now);
        self.end = Duration::ZERO;
        self.at = to;
    }

    /// The picture for now, unless it was taken before.
    fn frame(&mut self, now: Instant) -> Option<Frame> {
        self.settle(now);
        let position = self.position(now);
        let next = self.frames.front()?;
        if !self.is_first && next.at > position {
            return None;
        }
        self.is_first = false;
        self.frames.pop_front()
    }

    fn take(&mut self, part: Part, now: Instant) {
        match part {
            Part::Frame(frame) => {
                // Each stays about as long as the one before it did.
                let lasted = frame.at.saturating_sub(self.last);
                let lasts = lasted.clamp(Duration::from_millis(1), CLOSE);
                self.last = frame.at;
                self.end = self.end.max(frame.at.saturating_add(lasts));
                let is_late = frame.at + LATE < self.position(now);
                if self.since.is_some() && is_late {
                    self.at = frame.at;
                    self.since = Some(now);
                }
                self.frames.push_back(frame);
                self.is_filled = true;
            }
            Part::Sound { at, samples } => {
                let format = self.facts.and_then(|facts| facts.sound);
                // Before the first picture nobody can wait, so the oldest has to go.
                while self.has_too_much_sound() {
                    self.sounds.pop_front();
                }
                if let Some(format) = format {
                    let end = at.saturating_add(length_of(samples.len(), format));
                    self.end = self.end.max(end);
                    self.sounds.push_back(Piece {
                        at,
                        samples,
                        used: 0,
                    });
                }
            }
            Part::End => {
                self.has_ended = true;
                self.is_filled = true;
            }
        }
        self.set_clock(now);
    }

    /// Whether more parts would only wait.
    fn is_full(&self) -> bool {
        if !self.is_filled {
            // The first picture must come, however much sound there is before it.
            return false;
        }
        self.frames.len() >= MOST_FRAMES
            || (!self.frames.is_empty() && self.sound() >= MOST_SOUND)
            || self.has_too_much_sound()
    }

    /// How much sound waits.
    fn sound(&self) -> Duration {
        let format = self.facts.and_then(|facts| facts.sound);
        format.map_or(Duration::ZERO, |format| {
            let samples = self.sounds.iter().map(|piece| piece.rest().len()).sum();
            length_of(samples, format)
        })
    }

    fn has_too_much_sound(&self) -> bool {
        self.sounds.len() >= TOO_MANY_PIECES || self.sound() >= TOO_MUCH_SOUND
    }

    /// Fills in the sound for a time that begins `after` from now.
    fn fill(&mut self, samples: &mut [f32], after: Duration, now: Instant) {
        self.settle(now);
        let format = self.facts.and_then(|facts| facts.sound);
        let (Some(format), true) = (format, self.since.is_some()) else {
            samples.fill(0.0);
            return;
        };
        let start = self.position(now) + after;
        let mut done = 0;
        while done < samples.len() {
            let Some(piece) = self.sounds.front_mut() else {
                break;
            };
            let wanted = start + length_of(done, format);
            let has = piece.start(format);
            if has + CLOSE < wanted {
                piece.used += samples_in(wanted - has, format).max(format.channels as usize);
            } else if wanted + CLOSE < has {
                let gap = samples_in(has - wanted, format).max(1);
                let end = (done + gap).min(samples.len());
                if let Some(gap) = samples.get_mut(done..end) {
                    gap.fill(0.0);
                }
                done = end;
            } else {
                let rest = piece.rest();
                let len = rest.len().min(samples.len() - done);
                if let (Some(to), Some(from)) = (samples.get_mut(done..done + len), rest.get(..len))
                {
                    to.copy_from_slice(from);
                }
                piece.used += len;
                done += len;
            }
            if piece.rest().is_empty() {
                self.sounds.pop_front();
            }
        }
        if let Some(rest) = samples.get_mut(done..) {
            rest.fill(0.0);
        }
        if self.is_muted {
            samples.fill(0.0);
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn fail(&self, error: PreviewError) {
        let mut state = self.lock();
        state.error = Some(error);
        state.wants_to_play = false;
        state.set_clock(Instant::now());
        drop(state);
        self.changed.notify_all();
    }

    /// Takes the parts as they come, until the movie is closed.
    fn read(&self, mut parts: Box<dyn MovieParts>) {
        loop {
            let (turn, part) = match parts.next() {
                Ok(next) => next,
                Err(error) => {
                    let is_wanted = {
                        let state = self.lock();
                        !state.is_closed && !state.is_over
                    };
                    if is_wanted {
                        self.fail(error);
                    }
                    return;
                }
            };
            let mut state = self.lock();
            if turn == state.turn {
                state.take(part, Instant::now());
                self.changed.notify_all();
            }
            loop {
                if state.is_closed || state.is_over {
                    return;
                }
                state.settle(Instant::now());
                if !state.is_full() {
                    break;
                }
                // What is too late makes room even when nobody looks.
                let rest = Duration::from_millis(20);
                state = if state.since.is_some() {
                    let waiting = self.changed.wait_timeout(state, rest);
                    waiting.unwrap_or_else(PoisonError::into_inner).0
                } else {
                    let waiting = self.changed.wait(state);
                    waiting.unwrap_or_else(PoisonError::into_inner)
                };
            }
        }
    }

    /// Does what the person asks for, until the movie is over or closed.
    fn lead(
        self: &Arc<Self>,
        jumper: &mut dyn Jumper,
        sounds: &dyn SoundOutput,
        format: Option<SoundFormat>,
    ) {
        let mut turn = 0;
        let mut sound = None;
        let mut state = self.lock();
        while !state.is_closed && !state.is_over {
            let to = (state.turn != turn).then_some(state.at);
            let plays = state.since.is_some();
            let is_done = to.is_none() && plays == sound.is_some();
            if is_done || (to.is_none() && format.is_none()) {
                state = if plays {
                    // The end comes even when nobody looks or listens.
                    let waiting = self.changed.wait_timeout(state, LATE);
                    waiting.unwrap_or_else(PoisonError::into_inner).0
                } else {
                    let waiting = self.changed.wait(state);
                    waiting.unwrap_or_else(PoisonError::into_inner)
                };
                state.settle(Instant::now());
                continue;
            }
            // Each jump is one turn, also those that nobody waited for.
            let turns = state.turn.wrapping_sub(turn);
            turn = state.turn;
            drop(state);
            for _ in 0..turns {
                jumper.jump(to.unwrap_or_default());
            }
            match format {
                Some(format) if plays && sound.is_none() => {
                    let source = Arc::new(Source(Arc::clone(self)));
                    sound = Some(sounds.play(format, source));
                }
                _ if !plays => sound = None,
                _ => {}
            }
            state = self.lock();
        }
    }
}

struct Source(Arc<Shared>);

impl SoundSource for Source {
    fn fill(&self, samples: &mut [f32], after: Duration) {
        self.0.lock().fill(samples, after, Instant::now());
        self.0.changed.notify_all();
    }
}

fn no_thread(error: &std::io::Error) -> PreviewError {
    let code = error.raw_os_error().unwrap_or_default();
    PreviewError::Other {
        code: code.cast_unsigned(),
    }
}

impl Player {
    /// Begins at `at` with a movie that is made to fit `within`.
    pub fn new(
        source: Arc<dyn PreviewSource>,
        sounds: Arc<dyn SoundOutput>,
        path: PathBuf,
        within: (u32, u32),
        at: Duration,
        is_muted: bool,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::new(at, true, is_muted)),
            changed: Condvar::new(),
        });
        if !at.is_zero() {
            shared.lock().turn = 1;
        }
        let stop = Arc::new(Stop::default());
        let player = Self {
            shared: Arc::clone(&shared),
            stop: Arc::clone(&stop),
        };
        let work = move || {
            let mut movie = match source.movie(&path, within, &stop) {
                Ok(movie) => movie,
                Err(error) => return shared.fail(error),
            };
            shared.lock().facts = Some(movie.facts);
            let reader = Arc::clone(&shared);
            let parts = movie.parts;
            let reading = thread::Builder::new()
                .name("movie parts".to_owned())
                .spawn(move || reader.read(parts));
            if let Err(error) = reading {
                return shared.fail(no_thread(&error));
            }
            shared.lead(&mut *movie.jumper, &*sounds, movie.facts.sound);
        };
        let leading = thread::Builder::new().name("movie".to_owned()).spawn(work);
        if let Err(error) = leading {
            player.shared.fail(no_thread(&error));
        }
        player
    }

    fn change(&self, change: impl FnOnce(&mut State, Instant)) {
        let mut state = self.shared.lock();
        let now = Instant::now();
        state.settle(now);
        change(&mut state, now);
        state.set_clock(now);
        drop(state);
        self.shared.changed.notify_all();
    }

    /// Goes on, or from the start when it rests at the end. Once it has played to the end it
    /// is closed, and takes a new player.
    pub fn play(&self) {
        self.change(|state, now| {
            if state.is_at_end(now) {
                state.jump(Duration::ZERO, now);
            }
            state.wants_to_play = state.error.is_none() && !state.is_over;
        });
    }

    pub fn pause(&self) {
        self.change(|state, _| state.wants_to_play = false);
    }

    /// Goes on from another place, or shows the picture there.
    pub fn jump(&self, to: Duration) {
        self.change(|state, now| {
            if !state.is_over {
                state.jump(to, now);
            }
        });
    }

    pub fn set_muted(&self, is_muted: bool) {
        self.change(|state, _| state.is_muted = is_muted);
    }

    pub fn look(&self) -> Look {
        let mut state = self.shared.lock();
        let now = Instant::now();
        state.settle(now);
        Look {
            at: state.shown_position(now),
            is_playing: state.wants_to_play,
            is_muted: state.is_muted,
            is_over: state.is_over,
            error: state.error,
        }
    }

    /// The picture that is to be seen now, unless it was taken before.
    pub fn frame(&self) -> Option<Frame> {
        let frame = self.shared.lock().frame(Instant::now());
        if frame.is_some() {
            self.shared.changed.notify_all();
        }
        frame
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.lock().is_closed = true;
        self.stop.stop();
        self.shared.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: SoundFormat = SoundFormat {
        rate: 1000,
        channels: 2,
    };

    fn ms(time: u64) -> Duration {
        Duration::from_millis(time)
    }

    fn frame(at: u64) -> Part {
        Part::Frame(Frame {
            at: ms(at),
            width: 1,
            height: 1,
            bgra: vec![0; 4],
        })
    }

    /// Sound of which each sample is its time in seconds.
    fn sound(from: u64, to: u64) -> Part {
        let samples = (from..to).flat_map(|at| [at as f32 / 1000.0; 2]).collect();
        Part::Sound {
            at: ms(from),
            samples,
        }
    }

    fn state(length: u64) -> State {
        let mut state = State::new(Duration::ZERO, true, false);
        state.facts = Some(MovieFacts {
            width: 1,
            height: 1,
            original: (1, 1),
            length: ms(length),
            sound: Some(FORMAT),
        });
        state
    }

    fn taken(state: &mut State, now: Instant) -> Option<Duration> {
        state.frame(now).map(|frame| frame.at)
    }

    #[test]
    fn pictures_come_at_their_times() {
        let mut state = state(1000);
        let opened = Instant::now();
        assert_eq!(taken(&mut state, opened), None);
        // The time begins with the first picture.
        let start = opened + ms(700);
        for at in [0, 40, 80, 120] {
            state.take(frame(at), start);
        }
        assert_eq!(taken(&mut state, start), Some(ms(0)));
        assert_eq!(taken(&mut state, start + ms(39)), None);
        assert_eq!(taken(&mut state, start + ms(41)), Some(ms(40)));
        assert_eq!(taken(&mut state, start + ms(42)), None);
        // One that nobody took in time is left out.
        assert_eq!(taken(&mut state, start + ms(125)), Some(ms(120)));
        assert_eq!(state.shown_position(start + ms(5000)), ms(1000));
    }

    #[test]
    fn the_time_stands_while_it_rests() {
        let mut state = state(1000);
        let start = Instant::now();
        state.take(frame(0), start);
        state.take(frame(40), start);
        state.wants_to_play = false;
        state.set_clock(start + ms(30));
        assert_eq!(state.position(start + ms(900)), ms(30));
        // The first picture is shown all the same.
        assert_eq!(taken(&mut state, start + ms(900)), Some(ms(0)));
        assert_eq!(taken(&mut state, start + ms(900)), None);
        state.wants_to_play = true;
        state.set_clock(start + ms(900));
        assert_eq!(taken(&mut state, start + ms(911)), Some(ms(40)));
    }

    #[test]
    fn a_jump_forgets_what_was_there() {
        let mut state = state(10_000);
        let start = Instant::now();
        state.take(frame(0), start);
        state.take(sound(0, 100), start);
        state.jump(ms(5000), start + ms(10));
        assert_eq!(state.turn, 1);
        assert_eq!(taken(&mut state, start + ms(20)), None);
        assert_eq!(state.position(start + ms(200)), ms(5000));
        state.take(frame(4980), start + ms(300));
        assert_eq!(taken(&mut state, start + ms(300)), Some(ms(4980)));
        assert_eq!(state.position(start + ms(310)), ms(5010));
    }

    #[test]
    fn it_ends_after_the_last_picture_and_sound() {
        let mut state = state(100);
        let start = Instant::now();
        state.take(frame(0), start);
        state.take(frame(40), start);
        state.take(Part::End, start);
        state.settle(start + ms(50));
        assert!(state.wants_to_play && !state.is_over);
        state.settle(start + ms(101));
        assert!(!state.wants_to_play && state.is_over);
        assert_eq!(state.shown_position(start + ms(500)), ms(100));
        // The last picture can still be taken.
        assert_eq!(taken(&mut state, start + ms(500)), Some(ms(40)));
    }

    /// The length in a file can be wrong either way.
    #[test]
    fn it_ends_with_what_there_is() {
        let start = Instant::now();
        // Pictures and sound go on behind the stated end.
        let mut long = state(100);
        for at in [0, 40, 80, 120, 160] {
            long.take(frame(at), start);
        }
        long.take(sound(0, 230), start);
        long.take(Part::End, start);
        long.settle(start + ms(225));
        assert!(!long.is_over);
        assert_eq!(taken(&mut long, start + ms(225)), Some(ms(160)));
        long.settle(start + ms(231));
        assert!(long.is_over);
        // Most of the file is missing.
        let mut cut = state(3_600_000);
        cut.take(frame(0), start);
        cut.take(frame(40), start);
        cut.take(Part::End, start);
        cut.settle(start + ms(100));
        assert!(cut.is_over);
        // The last picture stays for a while.
        let mut slow = state(3000);
        slow.take(frame(0), start);
        slow.take(Part::End, start);
        slow.settle(start + ms(2900));
        assert!(!slow.is_over);
        slow.settle(start + ms(3001));
        assert!(slow.is_over);
    }

    #[test]
    fn a_flood_of_sound_is_not_kept() {
        let start = Instant::now();
        let mut state = state(10_000);
        for _ in 0..3 * TOO_MANY_PIECES {
            state.take(sound(0, 1), start);
        }
        assert!(state.sounds.len() <= TOO_MANY_PIECES);
        for _ in 0..30 {
            state.take(sound(0, 1000), start);
        }
        assert!(state.sound() <= TOO_MUCH_SOUND);
        // With a picture, others wait. That picture was used, and it is still too much.
        state.take(frame(0), start);
        assert!(state.is_full());
        assert!(state.frame(start).is_some());
        assert!(state.is_full());
        // Without sound by the facts, there is none.
        let mut silent = self::state(10_000);
        silent.facts = silent.facts.map(|facts| MovieFacts {
            sound: None,
            ..facts
        });
        silent.take(sound(0, 1000), start);
        assert!(silent.sounds.is_empty());
    }

    #[test]
    fn sound_goes_with_the_pictures() {
        let mut state = state(10_000);
        let start = Instant::now();
        state.take(sound(0, 200), start);
        let mut heard = [9.0; 20];
        state.fill(&mut heard, Duration::ZERO, start);
        assert_eq!(heard, [0.0; 20], "the time does not run yet");
        state.take(frame(0), start);

        let mut play = |state: &mut State, now: u64, after: u64| {
            state.fill(&mut heard, ms(after), start + ms(now));
            assert_eq!(heard[0], heard[1], "both channels");
            (heard[0] * 1000.0).round() as u64
        };
        assert_eq!(play(&mut state, 0, 0), 0);
        // A little too late or too early is no reason for a gap.
        assert_eq!(play(&mut state, 25, 0), 10);
        assert_eq!(play(&mut state, 5, 0), 20);
        // Far too late is.
        assert_eq!(play(&mut state, 100, 50), 150);
        // What is missing is silence, and what comes later is heard at its time.
        state.take(sound(300, 400), start);
        assert_eq!(play(&mut state, 165, 40), 0);
        assert_eq!(play(&mut state, 300, 10), 300);
        state.is_muted = true;
        assert_eq!(play(&mut state, 320, 0), 0);
        state.is_muted = false;
        assert_eq!(play(&mut state, 330, 0), 320);
        state.wants_to_play = false;
        state.set_clock(start + ms(340));
        assert_eq!(play(&mut state, 340, 0), 0);
    }

    #[test]
    fn everything_waits_for_pictures_that_are_late() {
        let mut state = state(10_000);
        let start = Instant::now();
        state.take(frame(0), start);
        state.take(frame(40), start + ms(300));
        assert_eq!(state.position(start + ms(300)), ms(300));
        state.take(frame(80), start + ms(1000));
        assert_eq!(state.position(start + ms(1000)), ms(80));
    }

    #[test]
    fn only_little_is_kept() {
        let mut state = state(10_000);
        let start = Instant::now();
        // Sound alone is no reason to wait before the first picture.
        for at in 0..30 {
            state.take(sound(at * 100, at * 100 + 100), start);
            assert!(!state.is_full());
        }
        state.take(frame(0), start);
        assert!(state.is_full());
        // Nobody listens and nobody looks.
        state.settle(start + ms(2000));
        assert!(!state.is_full());
        for at in 0..MOST_FRAMES as u64 {
            state.take(frame(2100 + at * 40), start + ms(2000));
        }
        assert!(state.is_full());
        state.settle(start + ms(2200));
        assert!(!state.is_full());
    }
}
