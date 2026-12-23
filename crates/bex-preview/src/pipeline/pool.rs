//! The threads that read and decode, with one-job mailboxes: work that nobody waits for any more never queues up.

use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::api::Cancel;

/// Decoders recurse, and hostile files make them recurse deeply.
const STACK: usize = 8 << 20;

/// What a job is for. Each has one mailbox; a worker looks into them in this order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Lane {
    /// Opening a newly selected file, and what of it is quick.
    Open,
    /// The part of a document that is scrolled to.
    View,
    /// The full tier.
    Full,
}

pub(super) struct Job {
    pub cancel: Cancel,
    pub run: Box<dyn FnOnce() + Send>,
}

/// What a pool has done so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Counts {
    /// Jobs that a worker began.
    pub started: u64,
    /// Of those, the ones that were cancelled before they ended.
    pub cancelled: u64,
    /// Jobs that a newer one replaced before a worker got to them.
    pub replaced: u64,
    /// The most jobs that ever waited at the same time.
    pub most_waiting: usize,
    /// Threads that were given up because a decoder didn't react.
    pub given_up: u64,
}

pub(super) struct Pool(Arc<Shared>);

struct Shared {
    name: &'static str,
    /// Threads at the same time, without the ones given up.
    size: usize,
    /// Behind everything else on the machine.
    low: bool,
    idle: Duration,
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    lanes: [Option<Job>; 3],
    /// Small things that must not happen on the main thread, such as closing files. All of them are done.
    chores: VecDeque<Box<dyn FnOnce() + Send>>,
    threads: Vec<Thread>,
    given_up: usize,
    last_id: u64,
    closed: bool,
    counts: Counts,
}

struct Thread {
    id: u64,
    number: usize,
    /// Set while a job runs.
    job: Option<Cancel>,
    /// When the job was first seen to be cancelled.
    cancelled: Option<Instant>,
    waiting: bool,
}

/// What [`Pool::check`] found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Health {
    Good,
    /// As many threads hang as are allowed to.
    Stuck,
}

impl State {
    fn waiting(&self) -> usize {
        self.lanes.iter().flatten().count()
    }

    fn take(&mut self) -> Option<Job> {
        self.lanes.iter_mut().find_map(Option::take)
    }

    /// Since when a cancelled job keeps the last free thread from what is waiting.
    fn blocked_since(&mut self, now: Instant, size: usize) -> Option<Instant> {
        for thread in &mut self.threads {
            if thread.job.as_ref().is_some_and(Cancel::is_cancelled) {
                thread.cancelled.get_or_insert(now);
            }
        }
        let busy = self.threads.iter().filter(|t| !t.waiting).count();
        if self.waiting() == 0 || busy < size {
            return None;
        }
        self.threads.iter().filter_map(|t| t.cancelled).min()
    }
}

impl Pool {
    /// No thread starts before there is work.
    pub fn new(name: &'static str, size: usize, low: bool, idle: Duration) -> Self {
        Self(Arc::new(Shared {
            name,
            size,
            low,
            idle,
            state: Mutex::default(),
            wake: Condvar::new(),
        }))
    }

    /// Puts a job into a mailbox, in place of the one that may be waiting there.
    pub fn put(&self, lane: Lane, job: Job) {
        let mut state = self.0.state.lock();
        if let Some(old) = state.lanes[lane as usize].replace(job) {
            old.cancel.cancel();
            state.counts.replaced += 1;
        }
        state.counts.most_waiting = state.counts.most_waiting.max(state.waiting());
        self.0.need_thread(&mut state);
    }

    /// Empties a mailbox.
    pub fn clear(&self, lane: Lane) {
        let mut state = self.0.state.lock();
        if let Some(old) = state.lanes[lane as usize].take() {
            old.cancel.cancel();
            state.counts.replaced += 1;
        }
    }

    /// Does something small when a worker has time.
    pub fn chore(&self, chore: impl FnOnce() + Send + 'static) {
        let mut state = self.0.state.lock();
        state.chores.push_back(Box::new(chore));
        self.0.need_thread(&mut state);
    }

    /// When a thread that hangs in a cancelled job has to be replaced. `None` while there is a free one for what is
    /// waiting, or the busy ones do what is wanted.
    pub fn check_at(&self, now: Instant, patience: Duration) -> Option<Instant> {
        self.0
            .state
            .lock()
            .blocked_since(now, self.0.size)
            .map(|t| t + patience)
    }

    /// Replaces threads that hang in a cancelled job for longer than `patience` while there is work waiting.
    pub fn check(&self, now: Instant, patience: Duration, most: usize) -> Health {
        let mut state = self.0.state.lock();
        let Some(first) = state.blocked_since(now, self.0.size) else {
            return Health::Good;
        };
        if now < first + patience {
            return Health::Good;
        }
        if state.given_up >= most {
            return Health::Stuck;
        }
        // It ends by itself when its job does, if ever.
        state.threads.retain(|t| t.cancelled != Some(first));
        let lost = self.0.size - state.threads.len();
        state.given_up += lost;
        state.counts.given_up += lost as u64;
        log::warn!(
            "a preview decoder does not react; {} going on without it",
            self.0.name
        );
        self.0.need_thread(&mut state);
        Health::Good
    }

    pub fn counts(&self) -> Counts {
        self.0.state.lock().counts
    }

    /// Threads that exist now, with the ones given up.
    #[cfg(test)]
    pub fn threads(&self) -> usize {
        let state = self.0.state.lock();
        state.threads.len() + state.given_up
    }

    /// Whether nothing runs and nothing waits.
    pub fn is_idle(&self) -> bool {
        let state = self.0.state.lock();
        let busy = state.threads.iter().any(|t| !t.waiting);
        !busy && state.waiting() == 0 && state.chores.is_empty()
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let mut state = self.0.state.lock();
        state.closed = true;
        for job in state.lanes.iter_mut().filter_map(Option::take) {
            job.cancel.cancel();
        }
        for thread in &state.threads {
            if let Some(cancel) = &thread.job {
                cancel.cancel();
            }
        }
        drop(state);
        self.0.wake.notify_all();
    }
}

impl Shared {
    /// Wakes a worker, or starts one if all are busy.
    fn need_thread(self: &Arc<Self>, state: &mut MutexGuard<'_, State>) {
        let free = state.threads.iter().filter(|t| t.waiting).count();
        let work = state.waiting() + usize::from(!state.chores.is_empty());
        if work <= free || state.threads.len() >= self.size {
            self.wake.notify_one();
            return;
        }
        let number = (1..)
            .find(|n| state.threads.iter().all(|t| t.number != *n))
            .unwrap_or(1);
        let name = if self.size > 1 {
            format!("{}-{number}", self.name)
        } else {
            self.name.to_owned()
        };
        state.last_id += 1;
        let id = state.last_id;
        let shared = self.clone();
        let started = thread::Builder::new()
            .name(name)
            .stack_size(STACK)
            .spawn(move || shared.run(id));
        match started {
            Ok(_) => state.threads.push(Thread {
                id,
                number,
                job: None,
                cancelled: None,
                waiting: false,
            }),
            // The system is out of memory or threads. The next job tries again.
            Err(e) => log::error!("can't start thread {}: {e}", self.name),
        }
    }

    fn run(&self, id: u64) {
        #[cfg(windows)]
        if self.low {
            crate::win::lower_priority();
        }
        #[cfg(not(windows))]
        let _ = self.low;
        let mut state = self.state.lock();
        let mut idle_since = Instant::now();
        loop {
            let me = |state: &State| state.threads.iter().position(|t| t.id == id);
            let Some(at) = me(&state) else {
                state.given_up -= 1; // while it was in its last job
                return;
            };
            if let Some(job) = state.take() {
                state.threads[at].job = Some(job.cancel.clone());
                state.counts.started += 1;
                let cancel = job.cancel;
                MutexGuard::unlocked(&mut state, || {
                    if catch_unwind(AssertUnwindSafe(job.run)).is_err() {
                        log::error!("a preview job panicked"); // the panic hook has logged the details
                    }
                });
                if cancel.is_cancelled() {
                    state.counts.cancelled += 1;
                }
                if let Some(at) = me(&state) {
                    (state.threads[at].job, state.threads[at].cancelled) = (None, None);
                }
                idle_since = Instant::now();
            } else if let Some(chore) = state.chores.pop_front() {
                MutexGuard::unlocked(&mut state, || {
                    let _ = catch_unwind(AssertUnwindSafe(chore));
                });
            } else if state.closed || idle_since.elapsed() >= self.idle {
                state.threads.retain(|t| t.id != id);
                return;
            } else {
                state.threads[at].waiting = true;
                self.wake.wait_until(&mut state, idle_since + self.idle);
                if let Some(at) = me(&state) {
                    state.threads[at].waiting = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    const WAIT: Duration = Duration::from_secs(5);

    fn job(run: impl FnOnce(&Cancel) + Send + 'static) -> Job {
        let cancel = Cancel::new();
        Job {
            cancel: cancel.clone(),
            run: Box::new(move || run(&cancel)),
        }
    }

    /// A job that takes until it is told to end, and doesn't care about being cancelled.
    fn deaf() -> (Job, Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (began, has_begun) = channel();
        let (end, may_end) = channel();
        let job = job(move |_| {
            let _ = began.send(());
            let _ = may_end.recv();
        });
        (job, has_begun, end)
    }

    #[test]
    fn only_the_newest_waiting_job_runs() {
        let pool = Pool::new("bex-test-pool", 1, false, WAIT);
        let (first, began, end) = deaf();
        pool.put(Lane::Open, first);
        began.recv_timeout(WAIT).unwrap();
        let (tx, rx) = channel();
        for i in 0..50 {
            let tx = tx.clone();
            pool.put(Lane::Open, job(move |_| tx.send(i).unwrap()));
        }
        end.send(()).unwrap();
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), 49);
        drop(tx);
        assert!(rx.recv_timeout(WAIT).is_err());
        let counts = pool.counts();
        assert_eq!(
            (counts.started, counts.replaced, counts.most_waiting),
            (2, 49, 1)
        );
    }

    #[test]
    fn deaf_threads_are_replaced() {
        let pool = Pool::new("bex-test-deaf", 1, false, WAIT);
        let start = Instant::now();
        let patience = Duration::from_millis(500);
        let mut ends = Vec::new();
        let (tx, rx) = channel();
        for round in 0..2 {
            let (first, began, end) = deaf();
            let cancel = first.cancel.clone();
            pool.put(Lane::Full, first);
            began.recv_timeout(WAIT).unwrap();
            ends.push(end);
            let tx = tx.clone();
            pool.put(Lane::Open, job(move |_| tx.send(round).unwrap()));
            assert_eq!(pool.check_at(start, patience), None); // busy, but wanted
            cancel.cancel();
            assert_eq!(pool.check_at(start, patience), Some(start + patience));
            assert_eq!(pool.check(start, patience, 1), Health::Good);
            if round == 0 {
                assert_eq!(pool.check(start + patience, patience, 1), Health::Good);
                assert_eq!(rx.recv_timeout(WAIT).unwrap(), 0);
                assert_eq!(pool.threads(), 2);
            } else {
                assert_eq!(pool.check(start + patience, patience, 1), Health::Stuck);
            }
        }
        for end in ends {
            end.send(()).unwrap();
        }
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), 1);
        while pool.threads() > 1 {
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn threads_end() {
        let pool = Pool::new("bex-test-end", 2, false, Duration::from_millis(30));
        let (tx, rx) = channel();
        for lane in [Lane::Open, Lane::Full] {
            let tx = tx.clone();
            pool.put(lane, job(move |_| tx.send(()).unwrap()));
        }
        pool.chore(move || tx.send(()).unwrap());
        for _ in 0..3 {
            rx.recv_timeout(WAIT).unwrap();
        }
        while pool.threads() > 0 {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(pool.is_idle());
    }
}
