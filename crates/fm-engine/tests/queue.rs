//! Jobs side by side, in line, on hold and stopped.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use fm_engine::ops::{
    Answer, Control, JobEvent, Jobs, Media, OpError, Question, Reply, Request, Summary, run,
};
use fm_testkit::{FakeDisk, FakePerson, Fault, Gate};

type Events = async_channel::Receiver<JobEvent>;

fn jobs(disk: &FakeDisk) -> Jobs {
    Jobs::new(Arc::new(disk.clone()), Arc::new(disk.clone()))
}

fn copy(items: &[&str], to: &str) -> Request {
    Request::Copy {
        items: items.iter().map(PathBuf::from).collect(),
        to: to.into(),
    }
}

/// Two drives that take eight files at once.
fn fast_drives() -> FakeDisk {
    let disk = FakeDisk::new();
    for drive in ["C:", "D:"] {
        disk.set_volume(drive, |volume| volume.media = Media::Solid);
    }
    disk
}

/// Waits until `is_so`, and fails the test if that never happens.
fn wait_until(what: &str, is_so: impl Fn() -> bool) {
    let start = Instant::now();
    while !is_so() {
        assert!(start.elapsed() < Duration::from_secs(10), "never: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn question(events: &Events) -> (Question, async_channel::Sender<Answer>) {
    match events.recv_blocking() {
        Ok(JobEvent::Asks { question, reply }) => (question, reply),
        other => panic!("no question but {other:?}"),
    }
}

fn end(events: &Events) -> Summary {
    match events.recv_blocking() {
        Ok(JobEvent::Ended(summary)) => summary,
        other => panic!("no end but {other:?}"),
    }
}

fn has_temp(disk: &FakeDisk) -> bool {
    disk.tree().iter().any(|line| line.contains(r"\~fm-"))
}

#[test]
fn jobs_on_the_same_volume_take_turns() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content of a");
    disk.file(r"C:\b", "content of b");
    disk.folder(r"D:\to");
    disk.give_second_letter("S:", "D:");
    let gate = Gate::default();
    let held = gate.clone();
    disk.before("copy", move || held.pass());
    let jobs = jobs(&disk);
    let (_, first) = jobs.start(copy(&[r"C:\a"], r"D:\to"));
    wait_until("the first copies", || {
        disk.calls().contains(&"copy a".to_owned())
    });
    // The second letter hides that it is the same drive.
    let (second, heard) = jobs.start(Request::Erase {
        items: vec![r"S:\to".into()],
    });
    wait_until("the second waits", || second.progress().is_waiting);
    std::thread::sleep(Duration::from_millis(20));
    assert!(heard.is_empty());
    // A new name does not have to wait.
    let (_, quick) = jobs.start(Request::Rename {
        item: r"C:\b".into(),
        name: "c".into(),
    });
    assert_eq!(end(&quick).done, 1);

    gate.allow(1);
    assert_eq!(end(&first).done, 1);
    let (asked, reply) = question(&heard);
    assert!(matches!(asked, Question::Erase { .. }));
    assert!(!second.progress().is_waiting);
    drop(reply);
    assert_eq!(end(&heard).skipped, 1);
}

#[test]
fn jobs_on_other_volumes_run_together() {
    let disk = FakeDisk::new();
    disk.add_drive("E:");
    disk.file(r"C:\a", "content");
    disk.file(r"E:\b", "content");
    let gate = Gate::default();
    let held = gate.clone();
    disk.before("copy", move || held.pass());
    let jobs = jobs(&disk);
    let (_, first) = jobs.start(copy(&[r"C:\a"], r"D:\"));
    wait_until("the first copies", || {
        disk.calls().contains(&"copy a".to_owned())
    });
    let (_, second) = jobs.start(copy(&[r"E:\b"], r"E:\"));
    assert_eq!(end(&second).done, 1);
    assert!(first.is_empty());
    gate.allow(1);
    assert_eq!(end(&first).done, 1);
}

#[test]
fn a_job_can_be_stopped_while_it_waits() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    disk.file(r"C:\b", "content");
    let gate = Gate::default();
    let held = gate.clone();
    disk.before("copy", move || held.pass());
    let jobs = jobs(&disk);
    let (_, first) = jobs.start(copy(&[r"C:\a"], r"D:\"));
    let (second, heard) = jobs.start(copy(&[r"C:\b"], r"D:\"));
    wait_until("the second waits", || second.progress().is_waiting);
    second.stop();
    assert!(end(&heard).is_cancelled);
    gate.allow(1);
    end(&first);
    assert!(!disk.tree().contains(&r"D:\b = content".to_owned()));
}

#[test]
fn many_files_at_once_keep_every_promise() {
    const FILES: usize = 40;
    let tree = |seed| {
        let disk = fast_drives();
        for ix in 0..FILES {
            let folder = ["", r"one\", r"one\two\", r"three\"][ix % 4];
            disk.file(&format!(r"C:\from\{folder}{ix}"), &format!("content {ix}."));
        }
        disk.folder(r"C:\from\empty");
        disk.link(r"C:\from\one\link", r"C:\elsewhere");
        disk.file(r"C:\elsewhere\kept", "not to be touched");
        for ix in [1, 2, 3, 17] {
            let folder = ["", r"one\", r"one\two\", r"three\"][ix % 4];
            disk.file(&format!(r"D:\from\{folder}{ix}"), &format!("before {ix}."));
        }
        disk.shake(seed);
        disk
    };
    let safe = |question: &Question| match question {
        Question::Stuck { .. } => Reply::Cancel,
        question => question.replies()[0],
    };
    for is_move in [false, true] {
        let items = vec![PathBuf::from(r"C:\from")];
        let to = PathBuf::from(r"D:\");
        let request = if is_move {
            Request::Move { items, to }
        } else {
            Request::Copy { items, to }
        };
        let undisturbed = tree(0);
        let person = FakePerson::new(safe);
        let control = Control::default();
        run(&request, &undisturbed, &undisturbed, &person, &control);
        let whole = undisturbed.tree();
        let calls = undisturbed.calls().len();
        let source = tree(0).tree();
        for seed in 0..100 {
            let disk = tree(seed as u64);
            let control = Arc::new(Control::default());
            // Every tenth order has nothing go wrong.
            if seed % 10 != 0 {
                let stop = Arc::clone(&control);
                let fault = match seed % 5 {
                    0 => Fault::Error(OpError::AccessDenied),
                    1 => Fault::Error(OpError::Disconnected),
                    2 => Fault::Error(OpError::DiskFull),
                    3 => Fault::Gone,
                    _ => Fault::First(Arc::new(move || stop.stop())),
                };
                disk.fail_at(1 + seed * 7919 % calls, fault);
            }
            let person = FakePerson::new(safe);
            let summary = run(&request, &disk, &disk, &person, &control);
            let now = disk.tree();
            let at = format!("move: {is_move}, seed {seed}: {summary:#?} {now:#?}");
            for ix in 0..FILES {
                let is_whole = |line: &String| {
                    line.ends_with(&format!("= content {ix}.")) && !line.contains(r"\~fm-")
                };
                assert!(now.iter().any(is_whole), "{ix} is lost, {at}");
            }
            for line in source.iter().filter(|line| line.contains("= before")) {
                assert!(now.contains(line), "{at}");
            }
            if !is_move {
                for line in source.iter().filter(|line| line.starts_with("C:")) {
                    assert!(now.contains(line), "{at}");
                }
            }
            for line in now.iter().filter(|line| line.contains(" = ")) {
                let is_known = source.contains(line) || whole.contains(line);
                assert!(line.contains(r"\~fm-") || is_known, "half a file, {at}");
            }
            let is_told = !summary.failed.is_empty() || summary.is_cancelled;
            assert!(is_told || now == whole, "silent, {at}");
            assert!(seed % 10 != 0 || now == whole, "{at}");
        }
    }
}

#[test]
fn one_question_at_a_time() {
    let disk = fast_drives();
    let names = ["a", "b", "c", "d"].map(|name| format!(r"C:\{name}"));
    for name in &names {
        disk.file(name, "new");
        disk.file(&name.replace("C:", "D:"), "old");
    }
    disk.file(r"C:\mixed", "a file");
    disk.file(r"D:\mixed\inner", "in a folder");
    let mut items = names.each_ref().map(String::as_str).to_vec();
    items.push(r"C:\mixed");
    let (_, heard) = jobs(&disk).start(copy(&items, r"D:\"));

    let (asked, reply) = question(&heard);
    std::thread::sleep(Duration::from_millis(20));
    assert!(heard.is_empty(), "a second question came");
    // Whichever comes first, an answer for all stands only for its own sort.
    let is_mixed = |question: &Question| matches!(question, Question::SameName { from, .. } if from.ends_with("mixed"));
    let answer = |question: &Question| Answer {
        reply: if is_mixed(question) {
            Reply::Skip
        } else {
            Reply::Replace
        },
        for_all: true,
    };
    reply.send_blocking(answer(&asked)).unwrap();
    let (second, reply) = question(&heard);
    assert_ne!(is_mixed(&asked), is_mixed(&second));
    reply.send_blocking(answer(&second)).unwrap();
    let summary = end(&heard);
    assert_eq!((summary.done, summary.skipped), (4, 1));
    let tree = disk.tree();
    assert_eq!(
        tree.iter().filter(|line| line.ends_with("= old")).count(),
        0
    );
    assert!(tree.contains(&r"D:\mixed\inner = in a folder".to_owned()));
}

#[test]
fn a_lost_drive_asks_once() {
    for reply in [Reply::Retry, Reply::Cancel] {
        let disk = fast_drives();
        for ix in 0..1000 {
            disk.file(&format!(r"C:\from\{ix}"), &format!("content {ix}."));
        }
        let source = disk.tree();
        let lost = disk.clone();
        disk.before("flush", move || lost.unplug(true));
        let (back, asked) = (disk.clone(), Arc::new(AtomicUsize::new(0)));
        let count = Arc::clone(&asked);
        let person = FakePerson::new(move |question| {
            assert!(matches!(question, Question::Stuck { .. }), "{question:?}");
            count.fetch_add(1, Ordering::Relaxed);
            // Long enough for the other threads to fail too.
            std::thread::sleep(Duration::from_millis(50));
            back.unplug(reply == Reply::Cancel);
            reply
        });
        let request = Request::Move {
            items: vec![r"C:\from".into()],
            to: r"D:\".into(),
        };
        let control = Control::default();
        let summary = run(&request, &disk, &disk, &person, &control);
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        disk.unplug(false);
        if reply == Reply::Retry {
            assert_eq!((summary.done, summary.failed.len()), (1000, 0));
            let progress = control.progress();
            assert_eq!(progress.bytes_done, progress.bytes);
            let arrived: Vec<_> = source.iter().map(|line| line.replace("C:", "D:")).collect();
            assert_eq!(disk.tree(), arrived);
            assert_eq!(summary.left_behind, <[PathBuf; 0]>::default());
        } else {
            assert!(summary.is_cancelled);
            for ix in 0..1000 {
                let is_whole = |line: &String| {
                    line.ends_with(&format!("= content {ix}.")) && !line.contains(r"\~fm-")
                };
                assert!(disk.tree().iter().any(is_whole), "{ix}");
            }
        }
    }
}

#[test]
fn pausing_holds_within_a_file() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    let (gate, reached) = (Gate::default(), Gate::default());
    let (held, reach) = (gate.clone(), reached.clone());
    disk.before("copy half", move || {
        reach.allow(1);
        held.pass();
    });
    let (control, heard) = jobs(&disk).start(copy(&[r"C:\a"], r"D:\"));
    reached.pass();
    control.pause();
    gate.allow(1);
    std::thread::sleep(Duration::from_millis(20));
    assert!(control.is_paused());
    assert!(heard.is_empty());
    assert!(has_temp(&disk), "it holds in the middle of the file");
    control.resume();
    assert_eq!(end(&heard).done, 1);
    let progress = control.progress();
    assert_eq!((progress.files_done, progress.files), (1, 1));
    assert_eq!((progress.bytes_done, progress.bytes), (7, 7));
}

#[test]
fn stopping_ends_a_paused_job() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "content");
    let reached = Gate::default();
    let reach = reached.clone();
    let jobs = jobs(&disk);
    // The job pauses itself as soon as it is in the middle of the file.
    let own: Arc<std::sync::OnceLock<Arc<Control>>> = Arc::default();
    let pause = Arc::clone(&own);
    disk.before("copy half", move || {
        pause.wait().pause();
        reach.allow(1);
    });
    let (control, heard) = jobs.start(copy(&[r"C:\a"], r"D:\"));
    own.set(Arc::clone(&control)).unwrap_or_default();
    reached.pass();
    std::thread::sleep(Duration::from_millis(20));
    assert!(heard.is_empty());
    let start = Instant::now();
    control.stop();
    assert!(end(&heard).is_cancelled);
    assert!(start.elapsed() < Duration::from_millis(100));
    assert_eq!(disk.tree(), [r"C:\a = content"]);
}

#[test]
fn a_dropped_window_cancels() {
    // Gone before the question.
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "new");
    disk.file(r"D:\a", "old");
    let before = disk.tree();
    let jobs = jobs(&disk);
    let (control, heard) = jobs.start(copy(&[r"C:\a"], r"D:\"));
    drop(heard);
    wait_until("the job is over", || control.is_stopped());
    assert_eq!(disk.tree(), before);

    // Gone with a question that it never took.
    let (control, heard) = jobs.start(copy(&[r"C:\a"], r"D:\"));
    wait_until("the question", || !heard.is_empty());
    drop(heard);
    wait_until("the job is over", || control.is_stopped());
    assert_eq!(disk.tree(), before);

    // Gone while the question is open.
    let (control, heard) = jobs.start(copy(&[r"C:\a"], r"D:\"));
    drop(question(&heard));
    assert!(end(&heard).is_cancelled);
    assert!(control.is_stopped());
    assert_eq!(disk.tree(), before);
}

#[test]
fn stopping_takes_back_an_open_question() {
    let disk = FakeDisk::new();
    disk.file(r"C:\a", "new");
    disk.file(r"D:\a", "old");
    let (control, heard) = jobs(&disk).start(copy(&[r"C:\a"], r"D:\"));
    let (_, reply) = question(&heard);
    control.stop();
    assert!(end(&heard).is_cancelled);
    assert!(reply.is_closed());
}
