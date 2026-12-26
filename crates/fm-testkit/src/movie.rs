use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use fm_engine::{
    Frame, Jumper, Movie, MovieFacts, MovieParts, Part, PreviewError, SoundFormat, SoundOutput,
    SoundSource,
};

/// 25 pictures a second.
const STEP: Duration = Duration::from_millis(40);

/// Moves on with each part. Its pictures are gray, one shade brighter each second.
#[derive(Default)]
struct Place {
    turn: u32,
    /// In steps, each with a picture and its sound.
    step: u32,
    has_sound: bool,
    is_over: bool,
}

type Shared = Arc<(Mutex<Place>, Condvar)>;

struct Parts {
    facts: MovieFacts,
    place: Shared,
}

struct Lead {
    place: Shared,
    open: Arc<AtomicUsize>,
}

pub(crate) fn movie(length: Duration, open: &Arc<AtomicUsize>) -> Movie {
    let place = Shared::default();
    let facts = MovieFacts {
        width: 2,
        height: 2,
        original: (640, 360),
        length,
        sound: Some(SoundFormat {
            rate: 8000,
            channels: 1,
        }),
    };
    open.fetch_add(1, Ordering::SeqCst);
    Movie {
        facts,
        parts: Box::new(Parts {
            facts,
            place: Arc::clone(&place),
        }),
        jumper: Box::new(Lead {
            place,
            open: Arc::clone(open),
        }),
    }
}

impl MovieParts for Parts {
    fn next(&mut self) -> Result<(u32, Part), PreviewError> {
        let (place, changed) = &*self.place;
        let mut place = place.lock().unwrap();
        loop {
            if place.is_over {
                return Err(PreviewError::Stopped);
            }
            let at = STEP * place.step;
            if at < self.facts.length {
                let turn = place.turn;
                place.has_sound = !place.has_sound;
                if place.has_sound {
                    let samples = vec![0.5; 320];
                    return Ok((turn, Part::Sound { at, samples }));
                }
                place.step += 1;
                let gray = u8::try_from(at.as_secs()).unwrap();
                return Ok((
                    turn,
                    Part::Frame(Frame {
                        at,
                        width: 2,
                        height: 2,
                        bgra: vec![gray; 16],
                    }),
                ));
            }
            if place.step != u32::MAX / 100 {
                place.step = u32::MAX / 100;
                return Ok((place.turn, Part::End));
            }
            place = changed.wait(place).unwrap();
        }
    }
}

impl Jumper for Lead {
    fn jump(&mut self, to: Duration) {
        let (place, changed) = &*self.place;
        let mut place = place.lock().unwrap();
        place.turn += 1;
        place.step = u32::try_from(to.as_millis() / STEP.as_millis()).unwrap();
        place.has_sound = false;
        changed.notify_all();
    }
}

impl Drop for Lead {
    fn drop(&mut self) {
        let (place, changed) = &*self.place;
        place.lock().unwrap().is_over = true;
        self.open.fetch_sub(1, Ordering::SeqCst);
        changed.notify_all();
    }
}

/// Listens to sound without playing it.
#[derive(Default)]
pub struct FakeSound {
    heard: Arc<Mutex<Heard>>,
}

#[derive(Default)]
struct Heard {
    playing: usize,
    loud: usize,
}

impl FakeSound {
    /// How many sounds play right now.
    pub fn playing(&self) -> usize {
        self.heard.lock().unwrap().playing
    }

    /// How many samples so far were no silence.
    pub fn loud(&self) -> usize {
        self.heard.lock().unwrap().loud
    }
}

struct Playing {
    heard: Arc<Mutex<Heard>>,
    is_over: Arc<Mutex<bool>>,
}

impl Drop for Playing {
    fn drop(&mut self) {
        *self.is_over.lock().unwrap() = true;
        self.heard.lock().unwrap().playing -= 1;
    }
}

impl SoundOutput for FakeSound {
    fn play(&self, _: SoundFormat, source: Arc<dyn SoundSource>) -> Box<dyn Send> {
        let heard = Arc::clone(&self.heard);
        let is_over = Arc::new(Mutex::new(false));
        let end = Arc::clone(&is_over);
        heard.lock().unwrap().playing += 1;
        let ear = Arc::clone(&heard);
        thread::spawn(move || {
            while !*end.lock().unwrap() {
                let mut samples = [0.0; 80];
                source.fill(&mut samples, Duration::ZERO);
                let loud = samples.iter().filter(|&&sample| sample != 0.0).count();
                ear.lock().unwrap().loud += loud;
                thread::sleep(Duration::from_millis(10));
            }
        });
        Box::new(Playing { heard, is_over })
    }
}
