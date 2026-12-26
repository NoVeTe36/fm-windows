//! What a preview reads, and what it leaves alone.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fm_engine::{Preview, PreviewError, Previewed, Previews};
use fm_testkit::{FakePreview, Gate};

const WITHIN: (u32, u32) = (800, 600);
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n and more";

fn next(previews: &Previews) -> Previewed {
    let start = Instant::now();
    loop {
        if let Ok(ready) = previews.ready.try_recv() {
            return ready;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no preview");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn lines(preview: Result<Preview, PreviewError>) -> (Vec<String>, bool) {
    match preview {
        Ok(Preview::Text(text)) => (text.lines, text.is_cut),
        other => panic!("not a text: {other:?}"),
    }
}

#[test]
fn a_file_is_what_its_content_says() {
    let source = Arc::new(FakePreview::default());
    source.set("text.png", "one\ntwo");
    source.set("picture.txt", PNG);
    source.set("document", b"%PDF-1.7\n\xe2\xe3\xcf\xd3\n and more");
    source.set("other", b"\0\x01\x02\0");
    let previews = Previews::new(source.clone());
    let show = |name: &str| {
        let number = previews.show(PathBuf::from(name), WITHIN);
        let (answered, preview) = next(&previews);
        assert_eq!(answered, number);
        preview
    };
    assert_eq!(lines(show("text.png")).0, ["one", "two"]);
    assert!(matches!(show("picture.txt"), Ok(Preview::Picture(_))));
    let Ok(Preview::Picture(page)) = show("document") else {
        panic!("no page");
    };
    assert_eq!(page.pages, Some(3));
    assert_eq!(show("other"), Err(PreviewError::NotSupported));
    assert_eq!(show("nothing"), Err(PreviewError::NotFound));
    assert_eq!(source.reads().len(), 5);
}

#[test]
fn large_files_are_cut_or_refused() {
    let source = Arc::new(FakePreview::default());
    source.set("exact", "x\n".repeat(512 * 1024));
    source.set("more", "x\n".repeat(512 * 1024) + "x");
    source.set("large.png", [PNG, &vec![0; 2 * 1024 * 1024]].concat());
    source.set("huge.png", [PNG, &vec![0; 64 * 1024 * 1024]].concat());
    let previews = Previews::new(source);
    let show = |name: &str| {
        previews.show(PathBuf::from(name), WITHIN);
        next(&previews).1
    };
    assert!(!lines(show("exact")).1);
    assert!(lines(show("more")).1);
    assert!(show("large.png").is_ok());
    assert_eq!(show("huge.png"), Err(PreviewError::TooLarge));
}

#[test]
fn only_the_last_file_is_read() {
    let source = Arc::new(FakePreview::default());
    let gate = Gate::default();
    source.set_behind("0", "zero", &gate);
    for ix in 1..100 {
        source.set(ix.to_string(), ix.to_string());
    }
    let previews = Previews::new(source.clone());
    previews.show(PathBuf::from("0"), WITHIN);
    while source.reads().is_empty() {
        std::thread::yield_now();
    }
    for ix in 1..100 {
        previews.show(PathBuf::from(ix.to_string()), WITHIN);
    }
    gate.allow(1);
    assert_eq!(lines(next(&previews).1).0, ["99"]);
    assert_eq!(source.reads(), [PathBuf::from("0"), PathBuf::from("99")]);
    assert!(previews.ready.is_empty());
}

/// As with a server that is gone.
#[test]
fn a_file_that_hangs_does_not_hold_up_the_next() {
    let source = Arc::new(FakePreview::default());
    let gate = Gate::default();
    for ix in 0..5 {
        source.set_behind(format!("hangs {ix}"), "late", &gate);
    }
    source.set("fine", "fine");
    let previews = Previews::new(source.clone());
    for ix in 0..5 {
        previews.show(PathBuf::from(format!("hangs {ix}")), WITHIN);
        let start = Instant::now();
        while source.reads().len() <= ix {
            assert!(start.elapsed() < Duration::from_secs(10), "stuck at {ix}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    previews.show(PathBuf::from("fine"), WITHIN);
    assert_eq!(lines(next(&previews).1).0, ["fine"]);
    // Those that hung come back, say nothing, and all goes on.
    gate.allow(5);
    previews.show(PathBuf::from("fine"), WITHIN);
    assert_eq!(lines(next(&previews).1).0, ["fine"]);
    assert!(previews.ready.is_empty());
}

#[test]
fn nothing_comes_after_the_end() {
    let source = Arc::new(FakePreview::default());
    let gate = Gate::default();
    source.set_behind("slow", "slow", &gate);
    let previews = Previews::new(source.clone());
    previews.show(PathBuf::from("slow"), WITHIN);
    while source.reads().is_empty() {
        std::thread::yield_now();
    }
    previews.stop();
    gate.allow(1);
    std::thread::sleep(Duration::from_millis(50));
    assert!(previews.ready.is_empty());
}

#[test]
fn a_movie_shows_its_first_picture_and_is_closed() {
    let source = Arc::new(FakePreview::default());
    source.set_movie("film", Duration::from_secs(3));
    source.set("strange", b"RIFF\0\0\0\0AVI ");
    let previews = Previews::new(source.clone());
    previews.show(PathBuf::from("film"), WITHIN);
    let Ok(Preview::Movie(facts, frame)) = next(&previews).1 else {
        panic!("no movie");
    };
    assert_eq!(facts.length, Duration::from_secs(3));
    assert_eq!((frame.at, frame.bgra.len()), (Duration::ZERO, 16));
    assert_eq!(source.open_movies(), 0);
    previews.show(PathBuf::from("strange"), WITHIN);
    assert_eq!(next(&previews).1, Err(PreviewError::NoDecoder));
}
