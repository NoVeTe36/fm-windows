use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};

use crate::Stop;

/// How far a job has come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub files_done: u64,
    pub files: u64,
    pub bytes_done: u64,
    pub bytes: u64,
    /// The totals are still growing.
    pub is_counting: bool,
    /// An older job still uses the drive.
    pub is_waiting: bool,
}

/// The handle on a running job, for the window: watch it, hold it, end it.
#[derive(Default)]
pub struct Control {
    pub(super) stop: Stop,
    is_paused: Mutex<bool>,
    changed: Condvar,
    is_counting: AtomicBool,
    is_waiting: AtomicBool,
    files: AtomicU64,
    files_done: AtomicU64,
    bytes: AtomicU64,
    bytes_done: AtomicU64,
}

impl Control {
    pub fn pause(&self) {
        *self
            .is_paused
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = true;
    }

    pub fn resume(&self) {
        *self
            .is_paused
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = false;
        self.changed.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        *self
            .is_paused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the job soon. What is done stays done.
    pub fn stop(&self) {
        // Under the lock, so that nobody who just looked goes to sleep.
        let paused = self
            .is_paused
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.stop.stop();
        drop(paused);
        self.changed.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        self.stop.is_stopped()
    }

    pub fn progress(&self) -> Progress {
        let read = |number: &AtomicU64| number.load(Ordering::Relaxed);
        Progress {
            files_done: read(&self.files_done),
            files: read(&self.files),
            bytes_done: read(&self.bytes_done),
            bytes: read(&self.bytes),
            is_counting: self.is_counting.load(Ordering::Relaxed),
            is_waiting: self.is_waiting.load(Ordering::Relaxed),
        }
    }

    /// Waits while the job is paused. Breaks once it should end.
    pub(super) fn go_on(&self) -> ControlFlow<()> {
        let paused = self
            .is_paused
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let paused = self
            .changed
            .wait_while(paused, |is_paused| *is_paused && !self.stop.is_stopped())
            .unwrap_or_else(PoisonError::into_inner);
        drop(paused);
        if self.stop.is_stopped() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }

    pub(super) fn set_counting(&self, is_counting: bool) {
        self.is_counting.store(is_counting, Ordering::Relaxed);
    }

    pub(super) fn set_waiting(&self, is_waiting: bool) {
        self.is_waiting.store(is_waiting, Ordering::Relaxed);
    }

    pub(super) fn expect(&self, bytes: u64) {
        self.files.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(super) fn finish_file(&self) {
        self.files_done.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn add_bytes(&self, bytes: u64) {
        self.bytes_done.fetch_add(bytes, Ordering::Relaxed);
    }

    /// What a file that starts over had counted.
    pub(super) fn take_bytes(&self, bytes: u64) {
        self.bytes_done.fetch_sub(bytes, Ordering::Relaxed);
    }
}
