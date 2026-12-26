//! Playing silence, which nobody in the room notices.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use fm_engine::{SoundFormat, SoundOutput, SoundSource};
use fm_win::WindowsSound;

#[derive(Default)]
struct Silence {
    samples: AtomicUsize,
    longest_way: AtomicUsize,
}

impl SoundSource for Silence {
    fn fill(&self, samples: &mut [f32], after: Duration) {
        samples.fill(0.0);
        self.samples.fetch_add(samples.len(), Ordering::Relaxed);
        self.longest_way
            .fetch_max(after.as_millis() as usize, Ordering::Relaxed);
    }
}

#[test]
fn sound_is_taken_as_fast_as_it_is_heard() {
    let silence = Arc::new(Silence::default());
    let format = SoundFormat {
        rate: 48_000,
        channels: 2,
    };
    let taken = || silence.samples.load(Ordering::Relaxed);
    let playing = WindowsSound.play(format, silence.clone());
    let start = Instant::now();
    while taken() == 0 {
        if start.elapsed() > Duration::from_secs(3) {
            println!("skipped: nothing here plays sound");
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let before = taken();
    std::thread::sleep(Duration::from_secs(1));
    let second = taken() - before;
    println!(
        "{second} samples in a second, {} ms ahead",
        silence.longest_way.load(Ordering::Relaxed)
    );
    assert!((80_000..112_000).contains(&second), "{second}");
    assert!(silence.longest_way.load(Ordering::Relaxed) < 300);
    drop(playing);
    std::thread::sleep(Duration::from_millis(300));
    let after = taken();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(taken(), after, "it plays on");
}
