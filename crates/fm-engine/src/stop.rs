use std::sync::{Mutex, PoisonError};

type Wake = Box<dyn Fn() + Send + Sync>;

/// Asks work on another thread to end.
#[derive(Default)]
pub struct Stop(Mutex<State>);

#[derive(Default)]
struct State {
    is_stopped: bool,
    wake: Option<Wake>,
}

impl Stop {
    /// Asks for the end. Does not wait for it.
    pub fn stop(&self) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.is_stopped = true;
        if let Some(wake) = state.wake.take() {
            wake();
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_stopped
    }

    /// Calls `wake` once the end is asked for, or right now if it already was. Replaces an
    /// earlier `wake`. It must be quick and must not use this `Stop`.
    pub fn on_stop(&self, wake: Wake) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.is_stopped {
            wake();
        } else {
            state.wake = Some(wake);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn a_waiting_side_is_woken_once_whatever_comes_first() {
        let woken = Arc::new(AtomicUsize::new(0));
        let count = || {
            let woken = Arc::clone(&woken);
            Box::new(move || {
                woken.fetch_add(1, Ordering::Relaxed);
            })
        };
        let stop = Stop::default();
        stop.on_stop(count());
        assert_eq!(woken.load(Ordering::Relaxed), 0);
        stop.stop();
        stop.stop();
        assert_eq!(woken.load(Ordering::Relaxed), 1);
        assert!(stop.is_stopped());

        stop.on_stop(count());
        assert_eq!(woken.load(Ordering::Relaxed), 2);
    }
}
