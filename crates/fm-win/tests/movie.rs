//! Taking movies apart in a helper that can do no harm.
//!
//! This program is its own helper, so it has its own `main` in place of the usual one. The
//! movies last 3 seconds at 25 pictures each. Of 320 by 180 pixels, the upper 60 rows are
//! green, and below that the left half is red and the right one blue.

#![expect(clippy::unwrap_used, reason = "a test may stop at the first surprise")]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use fm_engine::{Frame, Movie, Part, PreviewError, PreviewSource, Stop};
use fm_win::{DECODE_MOVIE, WindowsPreview, decode_movie};

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some(DECODE_MOVIE) {
        return decode_movie();
    }
    let tests: [(&str, fn()); 6] = [
        ("a_movie_comes_out_right", a_movie_comes_out_right),
        ("other_kinds_play_too", other_kinds_play_too),
        ("a_movie_goes_where_it_is_led", a_movie_goes_where_it_is_led),
        (
            "damaged_movies_are_only_an_error",
            damaged_movies_are_only_an_error,
        ),
        ("large_and_silent_movies_play", large_and_silent_movies_play),
        ("a_movie_can_be_stopped", a_movie_can_be_stopped),
    ];
    // As the usual one does with a name to filter by.
    let filter = std::env::args().skip(1).find(|arg| !arg.starts_with('-'));
    for (name, test) in tests {
        if filter
            .as_ref()
            .is_none_or(|filter| name.contains(&**filter))
        {
            let start = Instant::now();
            // A panic ends this program with an error, which is all that is needed.
            test();
            println!("test {name} ... ok, {:?}", start.elapsed());
        }
    }
    ExitCode::SUCCESS
}

fn data(name: &str) -> PathBuf {
    // Cargo starts tests in the folder of their crate.
    std::path::absolute(Path::new("tests").join("data").join(name)).unwrap()
}

fn open(path: &Path, within: (u32, u32)) -> Result<Movie, PreviewError> {
    let previews = WindowsPreview::new(std::env::current_exe().unwrap());
    previews.movie(path, within, &Stop::default())
}

fn colour(frame: &Frame, across: f32, down: f32) -> &'static str {
    let x = (frame.width as f32 * across) as usize;
    let y = (frame.height as f32 * down) as usize;
    let at = (y * frame.width as usize + x) * 4;
    match frame.bgra[at..at + 4] {
        [b, g, r, 255] if g > 180 && r < 80 && b < 80 => "green",
        [b, g, r, 255] if r > 180 && g < 80 && b < 80 => "red",
        [b, g, r, 255] if b > 180 && g < 80 && r < 80 => "blue",
        _ => "other",
    }
}

fn assert_picture(frame: &Frame) {
    assert_eq!(colour(frame, 0.5, 0.1), "green");
    assert_eq!(colour(frame, 0.25, 0.7), "red");
    assert_eq!(colour(frame, 0.75, 0.7), "blue");
}

/// All pictures until the end, and how long the sound was.
fn play(movie: &mut Movie) -> (Vec<Duration>, f32) {
    let format = movie.facts.sound.unwrap();
    let (mut times, mut samples) = (Vec::new(), 0);
    loop {
        match movie.parts.next().unwrap() {
            (_, Part::Frame(frame)) => {
                assert_eq!(
                    (frame.width, frame.height),
                    (movie.facts.width, movie.facts.height)
                );
                times.push(frame.at);
            }
            (_, Part::Sound { samples: more, .. }) => {
                assert!(more.iter().all(|sample| sample.abs() <= 1.0));
                samples += more.len();
            }
            (_, Part::End) => break,
        }
    }
    let rate = format.rate as f32 * format.channels as f32;
    (times, samples as f32 / rate)
}

fn a_movie_comes_out_right() {
    let mut movie = open(&data("movie.mp4"), (1000, 1000)).unwrap();
    println!("{:?}", movie.facts);
    assert_eq!(movie.facts.original, (320, 180));
    assert_eq!((movie.facts.width, movie.facts.height), (320, 180));
    let length = movie.facts.length.as_secs_f32();
    assert!((2.9..3.2).contains(&length), "{length}");
    let first = loop {
        if let (0, Part::Frame(frame)) = movie.parts.next().unwrap() {
            break frame;
        }
    };
    assert_picture(&first);
    let (times, sound) = play(&mut movie);
    assert_eq!(times.len(), 74);
    assert!(times.is_sorted());
    assert!((2.8..3.3).contains(&sound), "{sound}");

    let movie = open(&data("movie.mp4"), (100, 1000)).unwrap();
    assert_eq!((movie.facts.width, movie.facts.height), (100, 56));
}

fn first_picture(movie: &mut Movie) -> Frame {
    loop {
        if let (_, Part::Frame(frame)) = movie.parts.next().unwrap() {
            return frame;
        }
    }
}

/// Which ones play depends on what this Windows has.
fn other_kinds_play_too() {
    for name in ["movie.wmv", "movie.avi", "movie.mkv", "turned.mp4"] {
        let mut movie = match open(&data(name), (400, 400)) {
            Ok(movie) => movie,
            Err(error) => {
                println!("{name}: {error}");
                continue;
            }
        };
        let frame = first_picture(&mut movie);
        println!(
            "{name}: {:?}, top {}, left {}, right {}, bottom {}",
            movie.facts,
            colour(&frame, 0.5, 0.1),
            colour(&frame, 0.1, 0.5),
            colour(&frame, 0.9, 0.5),
            colour(&frame, 0.5, 0.95),
        );
        if name == "turned.mp4" {
            let colours = [(0.5, 0.1), (0.1, 0.5), (0.5, 0.95)]
                .map(|(across, down)| colour(&frame, across, down));
            assert_eq!(colours, ["blue", "green", "red"]);
        } else {
            assert_picture(&frame);
        }
        let (times, sound) = play(&mut movie);
        println!("{name}: {} more pictures, sound of {sound} s", times.len());
        assert_eq!(times.len(), 74, "{name}");
    }
}

fn a_movie_goes_where_it_is_led() {
    let mut movie = open(&data("movie.mp4"), (400, 400)).unwrap();
    let start = first_picture(&mut movie).at;
    let mut first_after = |to: u64, turn: u32| {
        movie.jumper.jump(Duration::from_millis(to));
        loop {
            if let (now, Part::Frame(frame)) = movie.parts.next().unwrap()
                && now == turn
            {
                assert_picture(&frame);
                return frame.at;
            }
        }
    };
    let after = first_after(2010, 1);
    assert!((1960..=2010).contains(&after.as_millis()), "{after:?}");
    // The last picture is there for the very end.
    let after = first_after(3000, 2);
    assert!((2900..=3000).contains(&after.as_millis()), "{after:?}");
    assert_eq!(first_after(0, 3), start);
    // From the end too.
    play(&mut movie);
    movie.jumper.jump(Duration::ZERO);
    let (turn, _) = movie.parts.next().unwrap();
    assert_eq!(turn, 4);
}

fn damaged_movies_are_only_an_error() {
    let folder = std::env::temp_dir().join(format!("fm-movie-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let good = std::fs::read(data("movie.mp4")).unwrap();
    let path = folder.join("cut.mp4");
    let mut results = Vec::new();
    for len in [64, 1000, good.len() / 2] {
        std::fs::write(&path, &good[..len]).unwrap();
        results.push(open(&path, (400, 400)).map(|_| ()));
    }
    std::fs::write(&path, "just words").unwrap();
    let words = open(&path, (400, 400)).map(|_| ());
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(results.iter().all(Result::is_err), "{results:?}");
    assert_eq!(words, Err(PreviewError::NotSupported));
}

/// Without the help of the graphics card, and with little memory.
fn large_and_silent_movies_play() {
    let mut movie = open(&data("large.mp4"), (1280, 720)).unwrap();
    assert_eq!(movie.facts.original, (3840, 2160));
    assert_eq!(movie.facts.sound, None);
    let start = Instant::now();
    let mut count = 0;
    while !matches!(movie.parts.next().unwrap(), (_, Part::End)) {
        count += 1;
    }
    println!("{count} large pictures in {:?}", start.elapsed());
    assert_eq!(count, 90);
    let mut movie = open(&data("quiet.mp4"), (400, 400)).unwrap();
    assert_eq!(movie.facts.sound, None);
    assert_eq!(colour(&first_picture(&mut movie), 0.5, 0.5), "red");
}

fn a_movie_can_be_stopped() {
    let mut movie = open(&data("movie.mp4"), (400, 400)).unwrap();
    let start = Instant::now();
    drop(movie.jumper);
    while movie.parts.next().is_ok() {}
    assert!(start.elapsed() < Duration::from_secs(2));
}
