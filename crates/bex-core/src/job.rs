//! Cancelling, pausing and counting long work.

use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed},
    },
};

use parking_lot::{Condvar, Mutex};

use crate::error::{Error, Result};

/// A flag that is set once and checked often. Clones share it.
///
/// Every loop that can run longer than 5 ms checks it. A call that is already waiting for a disk or a server can't be
/// interrupted by it and ends on its own time, so whoever cancels must not wait for the worker.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    /// A flag that is not set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the work to stop. There is no way back; start again with a new flag.
    pub fn cancel(&self) {
        self.0.store(true, Relaxed);
    }

    /// Whether the work should stop.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Relaxed)
    }

    /// `Err` with kind `Cancelled` once the flag is set. For use with `?` inside loops.
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(Error::cancelled())
        } else {
            Ok(())
        }
    }

    /// Runs `work`, and lets the blocking calls in it that take no flag of their own see this one:
    /// [`Backend::open_read`](crate::backend::Backend::open_read) and `open_write`, and every `read`, `write` and
    /// `commit` on what they return.
    ///
    /// A backend that can give up a call it is already waiting in looks at [`current`](Self::current) and then ends the
    /// call with `Cancelled` within a fraction of a second. S3 does. Others ignore it, so keep checking the flag between
    /// calls. It holds for this thread only, and until `work` returns.
    pub fn watch<T>(&self, work: impl FnOnce() -> T) -> T {
        let _restore = Restore(CURRENT.replace(Some(self.clone())));
        work()
    }

    /// The flag of the innermost [`watch`](Self::watch) on this thread. For backends.
    pub fn current() -> Option<Self> {
        CURRENT.with_borrow(Clone::clone)
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Cancel>> = const { RefCell::new(None) };
}

/// Puts back what was watched before, also after a panic.
struct Restore(Option<Cancel>);

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.set(self.0.take());
    }
}

/// Bytes that are between a transfer and its server: fetched ahead of whoever reads them, or written and not sent yet,
/// which counts below zero. Clones share the number.
///
/// Whoever shows progress adds it to what was read and written. A backend that works in large parts, side by side, takes
/// everything at once and then nothing for a long time, or gives it out like that. S3 does.
#[derive(Clone, Debug, Default)]
pub struct Transit(Arc<AtomicI64>);

impl Transit {
    /// For backends. Each takes back at the end what it has added.
    pub fn add(&self, bytes: i64) {
        self.0.fetch_add(bytes, Relaxed);
    }

    /// The number now.
    pub fn get(&self) -> i64 {
        self.0.load(Relaxed)
    }

    /// Runs `work`, and lets what is opened in it for reading or writing report here for as long as it is open. It holds
    /// for this thread only, like [`Cancel::watch`].
    pub fn watch<T>(&self, work: impl FnOnce() -> T) -> T {
        struct Restore(Option<Transit>);
        impl Drop for Restore {
            fn drop(&mut self) {
                TRANSIT.set(self.0.take());
            }
        }
        let _restore = Restore(TRANSIT.replace(Some(self.clone())));
        work()
    }

    /// The one of the innermost [`watch`](Self::watch) on this thread. For backends.
    pub fn current() -> Option<Self> {
        TRANSIT.with_borrow(Clone::clone)
    }
}

thread_local! {
    static TRANSIT: RefCell<Option<Transit>> = const { RefCell::new(None) };
}

/// Controls one long operation: a copy, an extraction, a scan. Share it in an `Arc`.
///
/// Workers call [`checkpoint`](Self::checkpoint) between chunks and between items and count what they did in
/// [`stats`](Self::stats). The UI reads the counters about ten times a second while the job is visible. Workers never
/// send a message per item.
#[derive(Debug, Default)]
pub struct JobCtl {
    cancel: Cancel,
    paused: Mutex<bool>,
    resume: Condvar,
    /// The counters, written by the workers.
    pub stats: Stats,
}

impl JobCtl {
    /// A job that is neither paused nor cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Call between chunks of at most 1 MiB and between items. Waits here while the job is paused. `Err` with kind
    /// `Cancelled` when it should stop.
    pub fn checkpoint(&self) -> Result<()> {
        // The lock is only ever held for a moment, but a copy loop passes here thousands of times a second.
        let mut paused = self.paused.lock();
        while *paused && !self.cancel.is_cancelled() {
            self.resume.wait(&mut paused);
        }
        drop(paused);
        self.cancel.check()
    }

    /// Stops the workers at their next checkpoint, also when paused.
    pub fn cancel(&self) {
        // Under the lock, so that a worker can't go to sleep between its check and this wake-up.
        let _paused = self.paused.lock();
        self.cancel.cancel();
        self.resume.notify_all();
    }

    /// Whether the job was cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// The flag to pass to calls that take one, such as those of [`Backend`](crate::backend::Backend).
    ///
    /// Only read it. Setting it does not wake workers that are paused: use [`JobCtl::cancel`] for that.
    pub fn cancel_flag(&self) -> &Cancel {
        &self.cancel
    }

    /// Holds the workers at their next checkpoint, or lets them go on.
    pub fn set_paused(&self, paused: bool) {
        *self.paused.lock() = paused;
        self.resume.notify_all();
    }

    /// Whether the job is paused.
    pub fn is_paused(&self) -> bool {
        *self.paused.lock()
    }
}

/// Counters of a job. Written by any number of workers, read by the UI.
#[derive(Debug, Default)]
pub struct Stats {
    bytes_done: AtomicU64,
    bytes_total: AtomicU64,
    items_done: AtomicU64,
    items_total: AtomicU64,
    total_is_final: AtomicBool,
}

impl Stats {
    /// Bytes that were just copied, extracted or read.
    pub fn add_bytes(&self, bytes: u64) {
        self.bytes_done.fetch_add(bytes, Relaxed);
    }

    /// Items that are now finished.
    pub fn add_items(&self, items: u64) {
        self.items_done.fetch_add(items, Relaxed);
    }

    /// Takes back bytes that have to be done again, for example after a failed attempt.
    pub fn undo_bytes(&self, bytes: u64) {
        let _ = self
            .bytes_done
            .try_update(Relaxed, Relaxed, |done| Some(done.saturating_sub(bytes)));
    }

    /// More work that was found.
    pub fn add_total(&self, items: u64, bytes: u64) {
        self.items_total.fetch_add(items, Relaxed);
        self.bytes_total.fetch_add(bytes, Relaxed);
    }

    /// All work has been found. Before this, a percentage or a remaining time would be wrong.
    pub fn finish_total(&self) {
        self.total_is_final.store(true, Relaxed);
    }

    /// The numbers now. Taken one after the other, so while workers run they can be off by an item or two.
    pub fn read(&self) -> Progress {
        Progress {
            bytes_done: self.bytes_done.load(Relaxed),
            bytes_total: self.bytes_total.load(Relaxed),
            items_done: self.items_done.load(Relaxed),
            items_total: self.items_total.load(Relaxed),
            total_is_final: self.total_is_final.load(Relaxed),
        }
    }
}

/// What [`Stats`] said at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// Bytes finished.
    pub bytes_done: u64,
    /// Bytes found so far.
    pub bytes_total: u64,
    /// Items finished.
    pub items_done: u64,
    /// Items found so far.
    pub items_total: u64,
    /// Whether the totals can still grow.
    pub total_is_final: bool,
}

impl Progress {
    /// From 0 to 1, by bytes, or by items when there are no bytes. `None` until the total is final.
    pub fn fraction(&self) -> Option<f32> {
        if !self.total_is_final {
            return None;
        }
        let (done, total) = if self.bytes_total > 0 {
            (self.bytes_done, self.bytes_total)
        } else {
            (self.items_done, self.items_total)
        };
        Some(if total == 0 {
            1.0
        } else {
            (done as f64 / total as f64).min(1.0) as f32
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use std::{sync::mpsc, thread, time::Duration};

    #[test]
    fn pause_holds_and_resume_releases() {
        let job = Arc::new(JobCtl::new());
        job.set_paused(true);
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn({
            let job = job.clone();
            move || {
                let result = job.checkpoint();
                tx.send(result).unwrap();
            }
        });
        assert!(
            rx.recv_timeout(Duration::from_millis(30)).is_err(),
            "should be held"
        );
        job.set_paused(false);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Ok(()));
        worker.join().unwrap();
    }

    #[test]
    fn cancel_wakes_a_paused_worker() {
        let job = Arc::new(JobCtl::new());
        job.set_paused(true);
        let worker = thread::spawn({
            let job = job.clone();
            move || job.checkpoint()
        });
        thread::sleep(Duration::from_millis(20));
        job.cancel();
        assert_eq!(
            worker.join().unwrap().unwrap_err().kind(),
            ErrorKind::Cancelled
        );
        assert!(job.cancel_flag().is_cancelled() && job.is_cancelled());
    }

    #[test]
    fn watching() {
        let (outer, inner) = (Cancel::new(), Cancel::new());
        assert!(Cancel::current().is_none());
        outer.watch(|| {
            let _ = std::panic::catch_unwind(|| inner.watch(|| panic!("on purpose")));
            inner.watch(|| {
                inner.cancel();
                assert!(Cancel::current().is_some_and(|c| c.is_cancelled()));
            });
            assert!(Cancel::current().is_some_and(|c| !c.is_cancelled()));
            // Another thread has its own.
            assert!(
                thread::spawn(|| Cancel::current().is_none())
                    .join()
                    .unwrap()
            );
        });
        assert!(Cancel::current().is_none());
    }

    #[test]
    fn counting() {
        let stats = Stats::default();
        stats.add_total(4, 200);
        stats.add_bytes(150);
        stats.undo_bytes(50);
        assert_eq!(stats.read().fraction(), None);
        stats.finish_total();
        assert_eq!(stats.read().fraction(), Some(0.5));
        stats.undo_bytes(1000);
        assert_eq!(stats.read().bytes_done, 0);

        let empty = Stats::default();
        empty.finish_total();
        assert_eq!(empty.read().fraction(), Some(1.0));
    }
}
