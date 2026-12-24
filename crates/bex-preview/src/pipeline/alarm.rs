//! Wakes the UI when a moment has come: the end of a rest, the time for a spinner.
//!
//! The main thread moves the moment at every step of a held arrow key, so there is no lock here either: see
//! [`pool`](super::pool).

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};

/// One moment that can be moved. Its thread exists only while there is one to wait for.
pub(super) struct Alarm {
    shared: Arc<Shared>,
    thread: Option<thread::Thread>,
}

struct Shared {
    /// What the moments are counted from.
    start: Instant,
    /// In nanoseconds, or [`NEVER`].
    at: AtomicU64,
    /// Whether the thread will look at `at` again.
    running: AtomicBool,
    closed: AtomicBool,
    ring: Box<dyn Fn() + Send + Sync>,
}

const NEVER: u64 = u64::MAX;

/// The thread waits this long for a new moment after the last. Moments come in quick succession.
const LINGER: Duration = Duration::from_secs(1);

impl Alarm {
    pub fn new(ring: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            shared: Arc::new(Shared {
                start: Instant::now(),
                at: AtomicU64::new(NEVER),
                running: AtomicBool::new(false),
                closed: AtomicBool::new(false),
                ring: Box::new(ring),
            }),
            thread: None,
        }
    }

    /// Rings at this moment instead of the one set before.
    pub fn set(&mut self, at: Option<Instant>) {
        let shared = &self.shared;
        let at = at.map_or(NEVER, |at| shared.count(at));
        // A thread that wakes too early looks again, so only an earlier moment has to wake it.
        if at >= shared.at.swap(at, SeqCst) {
            return;
        }
        if shared.running.swap(true, SeqCst) {
            if let Some(thread) = &self.thread {
                thread.unpark();
            }
            return;
        }
        let shared = self.shared.clone();
        let started = thread::Builder::new()
            .name("bex-preview-time".into())
            .stack_size(64 << 10)
            .spawn(move || shared.run());
        match started {
            Ok(thread) => self.thread = Some(thread.thread().clone()),
            Err(e) => {
                self.shared.running.store(false, SeqCst);
                self.shared.at.store(NEVER, SeqCst); // so that the next one tries again
                log::error!("can't start the preview timer: {e}");
            }
        }
    }
}

impl Drop for Alarm {
    fn drop(&mut self) {
        self.shared.closed.store(true, SeqCst);
        if let Some(thread) = &self.thread {
            thread.unpark();
        }
    }
}

impl Shared {
    fn count(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.start).as_nanos() as u64
    }

    fn run(&self) {
        #[cfg(windows)]
        crate::win::no_boost();
        let mut last = Instant::now();
        while !self.closed.load(SeqCst) {
            let at = self.at.load(SeqCst);
            let now = self.count(Instant::now());
            if at <= now {
                // Unless it has just been moved.
                if self.at.compare_exchange(at, NEVER, SeqCst, SeqCst).is_ok() {
                    (self.ring)();
                }
                last = Instant::now();
            } else if at != NEVER {
                thread::park_timeout(Duration::from_nanos(at - now));
                last = Instant::now();
            } else if let left = LINGER.saturating_sub(last.elapsed())
                && !left.is_zero()
            {
                thread::park_timeout(left);
            } else {
                self.running.store(false, SeqCst);
                // A moment that was set before that relies on this thread, unless there is a new one for it.
                if self.at.load(SeqCst) == NEVER || self.running.swap(true, SeqCst) {
                    return;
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
        let mut alarm = Alarm::new(move || tx.send(start.elapsed()).unwrap());
        let ms = |n| start + Duration::from_millis(n);
        alarm.set(Some(ms(5000)));
        alarm.set(Some(ms(10)));
        alarm.set(Some(ms(40)));
        let rang = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(rang >= Duration::from_millis(40), "{rang:?}");
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        alarm.set(Some(ms(0)));
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        // The thread has gone, and comes back.
        let gone = || !alarm.shared.running.load(SeqCst);
        while !gone() {
            thread::sleep(Duration::from_millis(5));
        }
        alarm.set(Some(ms(0)));
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
    }

    #[test]
    fn never_misses_a_moment() {
        let (tx, rx) = channel();
        let mut alarm = Alarm::new(move || tx.send(()).unwrap());
        // Windows rounds each wait up to 15 ms.
        for i in 0..if cfg!(windows) { 200 } else { 5000 } {
            alarm.set(Some(Instant::now() + Duration::from_secs(9)));
            alarm.set(Some(Instant::now() + Duration::from_micros(i % 40)));
            rx.recv_timeout(Duration::from_secs(3)).unwrap();
        }
    }
}
