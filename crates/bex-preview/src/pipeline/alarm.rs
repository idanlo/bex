//! Wakes the UI when a moment has come: the end of a rest, the time for a spinner.

use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use parking_lot::{Condvar, Mutex};

/// One moment that can be moved. Its thread exists only while there is one to wait for.
pub(super) struct Alarm(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    ring: Box<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct State {
    at: Option<Instant>,
    running: bool,
}

/// The thread waits this long for a new moment after the last. Moments come in quick succession.
const LINGER: Duration = Duration::from_secs(1);

impl Alarm {
    pub fn new(ring: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Arc::new(Shared {
            state: Mutex::default(),
            wake: Condvar::new(),
            ring: Box::new(ring),
        }))
    }

    /// Rings at this moment instead of the one set before.
    pub fn set(&self, at: Option<Instant>) {
        let mut state = self.0.state.lock();
        if state.at == at {
            return;
        }
        // A thread that wakes too early looks again, so only an earlier moment has to wake it.
        let sooner = at.is_some_and(|at| state.at.is_none_or(|old| at < old));
        state.at = at;
        if !sooner {
            return;
        }
        if state.running {
            self.0.wake.notify_one();
            return;
        }
        let shared = self.0.clone();
        let started = thread::Builder::new()
            .name("bex-preview-time".into())
            .stack_size(64 << 10)
            .spawn(move || shared.run());
        match started {
            Ok(_) => state.running = true,
            Err(e) => log::error!("can't start the preview timer: {e}"),
        }
    }
}

impl Drop for Alarm {
    fn drop(&mut self) {
        self.0.state.lock().at = None;
        self.0.wake.notify_one();
    }
}

impl Shared {
    fn run(&self) {
        let mut state = self.state.lock();
        loop {
            match state.at {
                Some(at) if at <= Instant::now() => {
                    state.at = None;
                    parking_lot::MutexGuard::unlocked(&mut state, || (self.ring)());
                }
                Some(at) => {
                    self.wake.wait_until(&mut state, at);
                }
                None => {
                    let waited = self.wake.wait_for(&mut state, LINGER);
                    if waited.timed_out() && state.at.is_none() {
                        state.running = false;
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn rings_once_at_the_last_moment_set() {
        let (tx, rx) = channel();
        let start = Instant::now();
        let alarm = Alarm::new(move || tx.send(start.elapsed()).unwrap());
        let ms = |n| start + Duration::from_millis(n);
        alarm.set(Some(ms(5000)));
        alarm.set(Some(ms(10)));
        alarm.set(Some(ms(40)));
        let rang = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(rang >= Duration::from_millis(40), "{rang:?}");
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        alarm.set(Some(ms(0)));
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
    }
}
