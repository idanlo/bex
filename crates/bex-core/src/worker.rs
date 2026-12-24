//! Named threads that exist only while there is work.

use std::{
    cmp::{self, Reverse},
    collections::{BinaryHeap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use parking_lot::{Condvar, Mutex};

type Job = Box<dyn FnOnce() + Send>;

/// How long a thread waits for more work before it ends. "Idle means idle" (architecture.md, section 1).
pub const IDLE: Duration = Duration::from_secs(5);

/// One named thread that runs jobs in order. It starts with the first job and ends a few seconds after the last, so an
/// idle Bex has no threads of its own.
///
/// Clones share the thread. When the last clone is dropped, jobs that were already posted still run, and then the thread
/// ends without waiting for more.
pub struct Worker(Arc<Shared>);

struct Shared {
    name: String,
    idle: Duration,
    queue: Mutex<Queue>,
    wake: Condvar,
    /// How many [`Worker`]s there are. Without one, no job can come any more.
    workers: AtomicUsize,
}

impl Clone for Worker {
    fn clone(&self) -> Self {
        self.0.workers.fetch_add(1, Ordering::Relaxed);
        Self(self.0.clone())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if self.0.workers.fetch_sub(1, Ordering::AcqRel) == 1 {
            // With the lock, the thread either sleeps already or has yet to look at the count.
            let _queue = self.0.queue.lock();
            self.0.wake.notify_one();
        }
    }
}

#[derive(Default)]
struct Queue {
    now: VecDeque<Job>,
    later: BinaryHeap<Reverse<Timed>>,
    posted: u64,
    running: bool,
}

struct Timed {
    due: Instant,
    order: u64,
    job: Job,
}

impl Worker {
    /// A worker that has not started yet. `name` is what debuggers and profilers show: see architecture.md, section 7.
    pub fn new(name: impl Into<String>) -> Self {
        Self::with_idle(name, IDLE)
    }

    /// The same with another time to live after the last job.
    pub fn with_idle(name: impl Into<String>, idle: Duration) -> Self {
        let (queue, wake) = Default::default();
        Self(Arc::new(Shared {
            name: name.into(),
            idle,
            queue,
            wake,
            workers: AtomicUsize::new(1),
        }))
    }

    /// Runs a job after the ones already waiting. Returns at once.
    ///
    /// A job that panics is logged and does not take the worker down. The answer says whether there is a thread to run
    /// it, which is only `false` when the system is out of memory or threads. The job is not lost then: it waits for
    /// the next post, which tries again.
    pub fn post(&self, job: impl FnOnce() + Send + 'static) -> bool {
        let mut queue = self.0.queue.lock();
        queue.now.push_back(Box::new(job));
        self.wake(queue)
    }

    /// Runs a job when `delay` has passed, or a little later if the worker is busy then. Answers like
    /// [`post`](Self::post).
    pub fn post_after(&self, delay: Duration, job: impl FnOnce() + Send + 'static) -> bool {
        let mut queue = self.0.queue.lock();
        queue.posted += 1;
        let timed = Timed {
            due: Instant::now() + delay,
            order: queue.posted,
            job: Box::new(job),
        };
        queue.later.push(Reverse(timed));
        self.wake(queue)
    }

    /// Whether the thread exists at the moment.
    pub fn is_running(&self) -> bool {
        self.0.queue.lock().running
    }

    fn wake(&self, mut queue: parking_lot::MutexGuard<'_, Queue>) -> bool {
        if queue.running {
            self.0.wake.notify_one();
            return true;
        }
        let shared = self.0.clone();
        let started = thread::Builder::new()
            .name(self.0.name.clone())
            .spawn(move || shared.run());
        queue.running = started.is_ok();
        drop(queue); // the logger has a worker too, and may be the one that is calling
        if let Err(e) = &started {
            log::error!("can't start thread {}: {e}", self.0.name);
        }
        started.is_ok()
    }
}

impl Shared {
    fn run(&self) {
        let mut idle_since = Instant::now();
        let mut queue = self.queue.lock();
        loop {
            let now = Instant::now();
            let due = queue.later.peek().map(|timed| timed.0.due);
            let job = if due.is_some_and(|due| due <= now) {
                queue.later.pop().map(|timed| timed.0.job)
            } else {
                queue.now.pop_front()
            };
            if let Some(job) = job {
                parking_lot::MutexGuard::unlocked(&mut queue, || {
                    if catch_unwind(AssertUnwindSafe(job)).is_err() {
                        log::error!("a job on {} panicked", self.name); // the panic hook has logged the details
                    }
                });
                idle_since = Instant::now();
                continue;
            }
            let until = match due {
                Some(due) => due,
                None if now >= idle_since + self.idle
                    || self.workers.load(Ordering::Acquire) == 0 =>
                {
                    // Still under the lock: a job posted from here on starts a new thread.
                    queue.running = false;
                    return;
                }
                None => idle_since + self.idle,
            };
            self.wake.wait_until(&mut queue, until);
        }
    }
}

impl PartialEq for Timed {
    fn eq(&self, other: &Self) -> bool {
        self.order == other.order
    }
}
impl Eq for Timed {}
impl PartialOrd for Timed {
    fn partial_cmp(&self, other: &Self) -> Option<cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Timed {
    fn cmp(&self, other: &Self) -> cmp::Ordering {
        (self.due, self.order).cmp(&(other.due, other.order))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn runs_in_order_on_its_own_thread() {
        let worker = Worker::new("bex-test-order");
        assert!(!worker.is_running());
        let (tx, rx) = channel();
        for i in 0..100 {
            let tx = tx.clone();
            worker.post(move || {
                tx.send((i, thread::current().name().map(str::to_owned)))
                    .unwrap()
            });
        }
        for i in 0..100 {
            assert_eq!(
                rx.recv_timeout(WAIT).unwrap(),
                (i, Some("bex-test-order".into()))
            );
        }
    }

    #[test]
    fn delays() {
        let worker = Worker::new("bex-test-delay");
        let (tx, rx) = channel();
        let start = Instant::now();
        for (name, ms) in [("c", 60), ("b", 30), ("a", 0)] {
            let tx = tx.clone();
            worker.post_after(Duration::from_millis(ms), move || {
                tx.send((name, start.elapsed())).unwrap()
            });
        }
        let got: Vec<_> = (0..3).map(|_| rx.recv_timeout(WAIT).unwrap()).collect();
        assert_eq!(got.iter().map(|g| g.0).collect::<String>(), "abc");
        assert!(got[2].1 >= Duration::from_millis(60));
    }

    #[test]
    fn ends_when_idle_and_starts_again() {
        let worker = Worker::with_idle("bex-test-idle", Duration::from_millis(20));
        let (tx, rx) = channel();
        for round in 0..3 {
            let sent = tx.clone();
            worker.post(move || sent.send(round).unwrap());
            assert_eq!(rx.recv_timeout(WAIT).unwrap(), round);
            let start = Instant::now();
            while worker.is_running() {
                assert!(start.elapsed() < WAIT, "should have ended");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn ends_with_its_last_owner() {
        let worker = Worker::new("bex-test-owner");
        let (tx, rx) = channel();
        let other = worker.clone();
        worker.post(|| {});
        let sent = tx.clone();
        worker.post_after(Duration::from_millis(30), move || sent.send(()).unwrap());
        let shared = Arc::downgrade(&worker.0);
        drop(worker);
        thread::sleep(Duration::from_millis(50));
        assert!(other.is_running(), "a clone may still have work");
        other.post_after(Duration::from_millis(30), move || tx.send(()).unwrap());
        drop(other);
        rx.recv_timeout(WAIT).unwrap();
        rx.recv_timeout(WAIT)
            .expect("what was posted before the end still runs");
        let start = Instant::now();
        while shared.strong_count() > 0 {
            assert!(start.elapsed() < IDLE / 2, "should have ended at once");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn survives_a_panic() {
        let worker = Worker::new("bex-test-panic");
        let (tx, rx) = channel();
        worker.post(|| panic!("on purpose"));
        worker.post(move || tx.send(()).unwrap());
        rx.recv_timeout(WAIT).unwrap();
    }
}
