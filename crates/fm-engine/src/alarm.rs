use std::sync::{Mutex, PoisonError, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// How long work may stay silent before the person is told.
const SLOW_AFTER: Duration = Duration::from_secs(2);

/// Work that says when it takes long to answer.
pub(crate) trait Slow: Send + Sync {
    /// Told once, some time after the work began, whether or not it has answered.
    fn is_due(&self);
}

/// Tells work that began a while ago. Every alarm has the same delay, so they are due in the
/// order they come in. Clones share one thread.
#[derive(Clone)]
pub(crate) struct Alarms(mpsc::Sender<(Instant, Weak<dyn Slow>)>);

impl Alarms {
    pub(crate) fn new() -> Self {
        let (alarms, pending) = mpsc::channel::<(Instant, Weak<dyn Slow>)>();
        // Without this thread everything still works, only nobody is told about delays.
        let _ = thread::Builder::new()
            .name("slow folder alarm".to_owned())
            .spawn(move || {
                for (due, work) in &pending {
                    thread::sleep(due.saturating_duration_since(Instant::now()));
                    if let Some(work) = work.upgrade() {
                        work.is_due();
                    }
                }
            });
        Self(alarms)
    }

    pub(crate) fn set(&self, work: Weak<dyn Slow>) {
        let _ = self.0.send((Instant::now() + SLOW_AFTER, work));
    }
}

/// Whether anything was answered yet. Guards the first answer, so that nothing about delays
/// ever follows a real one.
#[derive(Default)]
pub(crate) struct Answered(Mutex<bool>);

impl Answered {
    pub(crate) fn set(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }

    /// Runs `tell` unless there was an answer. None can come in between.
    pub(crate) fn or(&self, tell: impl FnOnce()) {
        let is_answered = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !*is_answered {
            tell();
        }
    }
}
