//! Playing made-up movies in real time.

#![allow(clippy::unwrap_used, reason = "a test may stop at the first surprise")]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fm_engine::{Player, PreviewError};
use fm_testkit::{FakePreview, FakeSound};

struct Test {
    previews: Arc<FakePreview>,
    sound: Arc<FakeSound>,
}

impl Test {
    fn new() -> Self {
        let previews = Arc::new(FakePreview::default());
        previews.set_movie("long", Duration::from_secs(60));
        previews.set_movie("short", Duration::from_millis(400));
        Self {
            previews,
            sound: Arc::default(),
        }
    }

    fn play(&self, name: &str, at: Duration) -> Player {
        let (previews, sound) = (self.previews.clone(), self.sound.clone());
        let path = PathBuf::from(name);
        Player::new(previews, sound, path, (100, 100), at, false)
    }
}

fn until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_movie_plays_to_its_end_and_again() {
    let test = Test::new();
    for _ in 0..2 {
        let player = test.play("short", Duration::ZERO);
        let mut last = None;
        let start = Instant::now();
        while player.look().is_playing {
            if let Some(frame) = player.frame() {
                assert!(last.is_none_or(|last| last < frame.at));
                last = Some(frame.at);
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(start.elapsed() >= Duration::from_millis(400));
        assert!(
            last.or_else(|| player.frame().map(|frame| frame.at))
                .is_some()
        );
        assert_eq!(player.look().at, Duration::from_millis(400));
        // Closed by itself, while the player is still there.
        until("all ends", || {
            test.sound.playing() == 0 && test.previews.open_movies() == 0
        });
        let look = player.look();
        assert!(look.is_over && look.error.is_none());
        player.play();
        player.jump(Duration::ZERO);
        assert!(player.look().is_over && !player.look().is_playing);
    }
    assert!(test.sound.loud() > 2000);
}

#[test]
fn it_rests_and_goes_elsewhere() {
    let test = Test::new();
    let player = test.play("long", Duration::from_secs(20));
    until("it begins at 20 s", || {
        player.frame().is_some_and(|frame| frame.at.as_secs() == 20)
    });
    until("sound", || test.sound.loud() > 0);
    player.pause();
    until("no sound", || test.sound.playing() == 0);
    let at = player.look().at;
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(player.look().at, at);

    // Many jumps in a row, as when the mouse is dragged.
    for to in 0..50 {
        player.jump(Duration::from_secs(to));
    }
    until("the picture at 49 s", || {
        player.frame().is_some_and(|frame| frame.at.as_secs() == 49)
    });
    assert_eq!(player.look().at, Duration::from_secs(49));
    assert!(!player.look().is_playing);
    player.play();
    until("it goes on", || player.look().at > Duration::from_secs(49));
}

#[test]
fn nothing_is_left_open() {
    let test = Test::new();
    let player = test.play("long", Duration::ZERO);
    until("it plays", || test.sound.loud() > 0);
    // Nobody looks at the pictures, as with a window that is minimized. It plays on.
    let loud = test.sound.loud();
    until("more sound", || test.sound.loud() > loud + 8000);
    drop(player);
    until("all is closed", || {
        test.previews.open_movies() == 0 && test.sound.playing() == 0
    });
}

#[test]
fn the_person_can_be_faster_than_the_movie() {
    let test = Test::new();
    let player = test.play("long", Duration::from_secs(5));
    player.pause();
    for to in 6..10 {
        player.jump(Duration::from_secs(to));
    }
    until("the picture at 9 s", || {
        player.frame().is_some_and(|frame| frame.at.as_secs() == 9)
    });
    assert!(!player.look().is_playing);
    assert_eq!(test.sound.loud(), 0);
    // Resting at the very end is not the end yet.
    player.jump(Duration::from_secs(60));
    std::thread::sleep(Duration::from_millis(50));
    assert!(!player.look().is_over);
    assert_eq!(player.look().at, Duration::from_secs(60));
    player.play();
    until("it begins again", || {
        player.frame().is_some_and(|frame| frame.at.as_secs() == 0)
    });
}

#[test]
fn an_error_ends_it() {
    let test = Test::new();
    let player = test.play("nowhere", Duration::ZERO);
    until("the error", || player.look().error.is_some());
    let look = player.look();
    assert_eq!(look.error, Some(PreviewError::NotFound));
    assert!(!look.is_playing);
    player.play();
    assert!(!player.look().is_playing);
}
