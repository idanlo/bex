//! The threads that read and decode, with one-job mailboxes: work that nobody waits for any more never queues up.
//!
//! The main thread posts to them at every step of a held arrow key, so there is no lock between it and them. With one,
//! it would wait for as long as Windows lets a worker rest that was interrupted while holding it.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::SeqCst, fence},
    },
    thread,
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender, unbounded};
use crossbeam_utils::atomic::AtomicCell;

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

type Run = Box<dyn FnOnce() + Send>;

pub(super) struct Job {
    pub cancel: Cancel,
    pub run: Run,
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

/// The main thread's side.
pub(super) struct Pool {
    shared: Arc<Shared>,
    chores: Sender<Run>,
    /// Threads at the same time, without the ones given up.
    size: usize,
    threads: Vec<Thread>,
    /// Those that hang, until their job ends after all.
    given_up: Vec<Thread>,
    /// Jobs that have not ended, as far as was noticed.
    posted: Vec<Posted>,
    last_id: u64,
    counts: Counts,
}

/// What the main thread and the workers both see. Nobody ever waits for anything in here.
struct Shared {
    name: &'static str,
    /// Behind everything else on the machine.
    low: bool,
    idle: Duration,
    lanes: [AtomicCell<Option<Box<Letter>>>; 3],
    /// Small things that must not happen on the main thread, such as closing files. All of them are done.
    chores: Receiver<Run>,
    closed: AtomicBool,
    started: AtomicU64,
    cancelled: AtomicU64,
}

/// A job in a mailbox.
struct Letter {
    job: Job,
    progress: Arc<AtomicU64>,
}

/// [`Letter::progress`]: in its mailbox, or ended. Anything else is the number of the thread that runs it.
const WAITING: u64 = 0;
const ENDED: u64 = u64::MAX;

/// A job as the main thread remembers it.
struct Posted {
    cancel: Cancel,
    progress: Arc<AtomicU64>,
    /// When it was first seen to be cancelled but running.
    cancelled: Option<Instant>,
}

struct Thread {
    id: u64,
    number: usize,
    seat: Arc<Seat>,
    handle: thread::Thread,
}

/// What the main thread and one worker have between them.
struct Seat {
    id: u64,
    /// [`BUSY`], [`RESTING`] or [`GONE`].
    state: AtomicU8,
    given_up: AtomicBool,
}

/// It looks into the mailboxes before it does anything else.
const BUSY: u8 = 0;
/// It needs to be woken.
const RESTING: u8 = 1;
/// It has ended, or is about to without looking again.
const GONE: u8 = 2;

impl Thread {
    fn is(&self, state: u8) -> bool {
        self.seat.state.load(SeqCst) == state
    }

    /// Wakes it, if it rests.
    fn wake(&self) -> bool {
        let state = &self.seat.state;
        let rested = state.compare_exchange(RESTING, BUSY, SeqCst, SeqCst);
        if rested.is_ok() {
            self.handle.unpark();
        }
        rested.is_ok()
    }
}

/// What [`Pool::check`] found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Health {
    Good,
    /// As many threads hang as are allowed to.
    Stuck,
}

impl Pool {
    /// No thread starts before there is work.
    pub fn new(name: &'static str, size: usize, low: bool, idle: Duration) -> Self {
        let (sender, chores) = unbounded();
        Self {
            shared: Arc::new(Shared {
                name,
                low,
                idle,
                lanes: Default::default(),
                chores,
                closed: AtomicBool::new(false),
                started: AtomicU64::new(0),
                cancelled: AtomicU64::new(0),
            }),
            chores: sender,
            size,
            threads: Vec::new(),
            given_up: Vec::new(),
            posted: Vec::new(),
            last_id: 0,
            counts: Counts::default(),
        }
    }

    /// Puts a job into a mailbox, in place of the one that may be waiting there.
    pub fn put(&mut self, lane: Lane, job: Job) {
        let progress = Arc::new(AtomicU64::new(WAITING));
        self.posted.retain(|p| p.progress.load(SeqCst) != ENDED);
        self.posted.push(Posted {
            cancel: job.cancel.clone(),
            progress: progress.clone(),
            cancelled: None,
        });
        let letter = Box::new(Letter { job, progress });
        let old = self.shared.lanes[lane as usize].swap(Some(letter));
        self.discard(old);
        self.counts.most_waiting = self.counts.most_waiting.max(self.waiting());
        self.need_thread();
    }

    /// Empties a mailbox. Returns whether a job was in it, which now never begins.
    pub fn clear(&mut self, lane: Lane) -> bool {
        let old = self.shared.lanes[lane as usize].take();
        let was_waiting = old.is_some();
        self.discard(old);
        was_waiting
    }

    fn discard(&mut self, old: Option<Box<Letter>>) {
        if let Some(old) = old {
            old.job.cancel.cancel();
            old.progress.store(ENDED, SeqCst);
            self.counts.replaced += 1;
            // It may be the last thing that keeps a file open.
            self.chore(move || drop(old));
        }
    }

    /// Does something small when a worker has time.
    pub fn chore(&mut self, chore: impl FnOnce() + Send + 'static) {
        let _ = self.chores.send(Box::new(chore));
        self.need_thread();
    }

    /// When a thread that hangs in a cancelled job has to be replaced. `None` while there is a free one for what is
    /// waiting, or the busy ones do what is wanted.
    pub fn check_at(&mut self, now: Instant, patience: Duration) -> Option<Instant> {
        self.blocked_since(now).map(|t| t + patience)
    }

    /// Replaces threads that hang in a cancelled job for longer than `patience` while there is work waiting.
    pub fn check(&mut self, now: Instant, patience: Duration, most: usize) -> Health {
        let Some(first) = self.blocked_since(now) else {
            return Health::Good;
        };
        if now < first + patience {
            return Health::Good;
        }
        self.given_up.retain(|t| !t.is(GONE));
        if self.given_up.len() >= most {
            return Health::Stuck;
        }
        for hung in self.posted.extract_if(.., |p| p.cancelled == Some(first)) {
            let on = hung.progress.load(SeqCst);
            for thread in self.threads.extract_if(.., |t| t.id == on) {
                // It ends by itself when its job does, if ever.
                thread.seat.given_up.store(true, SeqCst);
                self.given_up.push(thread);
                self.counts.given_up += 1;
            }
        }
        log::warn!(
            "a preview decoder does not react; {} going on without it",
            self.shared.name
        );
        self.need_thread();
        Health::Good
    }

    /// Since when a cancelled job keeps the last free thread from what is waiting.
    fn blocked_since(&mut self, now: Instant) -> Option<Instant> {
        for posted in &mut self.posted {
            let running = ![WAITING, ENDED].contains(&posted.progress.load(SeqCst));
            if running && posted.cancel.is_cancelled() {
                posted.cancelled.get_or_insert(now);
            } else {
                posted.cancelled = None;
            }
        }
        let busy = self.threads.iter().filter(|t| t.is(BUSY)).count();
        if self.waiting() == 0 || busy < self.size {
            return None;
        }
        self.posted.iter().filter_map(|p| p.cancelled).min()
    }

    fn waiting(&self) -> usize {
        let waits = |p: &&Posted| p.progress.load(SeqCst) == WAITING;
        self.posted.iter().filter(waits).count()
    }

    pub fn counts(&self) -> Counts {
        Counts {
            started: self.shared.started.load(SeqCst),
            cancelled: self.shared.cancelled.load(SeqCst),
            ..self.counts
        }
    }

    /// Threads that exist now, with the ones given up.
    #[cfg(test)]
    pub fn threads(&self) -> usize {
        let all = self.threads.iter().chain(&self.given_up);
        all.filter(|t| !t.is(GONE)).count()
    }

    /// Whether nothing runs and nothing waits.
    pub fn is_idle(&self) -> bool {
        self.waiting() == 0
            && self.shared.chores.is_empty()
            && !self.threads.iter().any(|t| t.is(BUSY))
    }

    /// Wakes a worker, or starts one if all are busy.
    fn need_thread(&mut self) {
        // Together with the one in `run`: either we see that a worker rests, or it sees what we have just posted.
        fence(SeqCst);
        self.threads.retain(|t| !t.is(GONE));
        if self.threads.iter().any(Thread::wake) || self.threads.len() >= self.size {
            return;
        }
        let number = (1..)
            .find(|n| self.threads.iter().all(|t| t.number != *n))
            .unwrap_or(1);
        let name = if self.size > 1 {
            format!("{}-{number}", self.shared.name)
        } else {
            self.shared.name.to_owned()
        };
        self.last_id += 1;
        let id = self.last_id;
        let seat = Arc::new(Seat {
            id,
            state: AtomicU8::new(BUSY),
            given_up: AtomicBool::new(false),
        });
        let (shared, its) = (self.shared.clone(), seat.clone());
        let started = thread::Builder::new()
            .name(name)
            .stack_size(STACK)
            .spawn(move || shared.run(&its));
        match started {
            Ok(thread) => self.threads.push(Thread {
                id,
                number,
                seat,
                handle: thread.thread().clone(),
            }),
            // The system is out of memory or threads. The next job tries again.
            Err(e) => log::error!("can't start thread {}: {e}", self.shared.name),
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shared.closed.store(true, SeqCst);
        for posted in &self.posted {
            posted.cancel.cancel();
        }
        for thread in &self.threads {
            thread.handle.unpark();
        }
    }
}

enum Work {
    Job(Box<Letter>),
    Chore(Run),
}

impl Shared {
    fn next(&self) -> Option<Work> {
        let job = self.lanes.iter().find_map(AtomicCell::take);
        job.map(Work::Job)
            .or_else(|| self.chores.try_recv().ok().map(Work::Chore))
    }

    fn run(&self, seat: &Seat) {
        #[cfg(windows)]
        {
            crate::win::no_boost();
            if self.low {
                crate::win::lower_priority();
            }
        }
        #[cfg(not(windows))]
        let _ = self.low;
        let ends = || self.closed.load(SeqCst) || seat.given_up.load(SeqCst);
        let mut idle_since = Instant::now();
        while !seat.given_up.load(SeqCst) {
            let mut work = self.next();
            if work.is_none() {
                seat.state.store(RESTING, SeqCst);
                fence(SeqCst);
                // What was posted before that wakes nobody.
                work = self.next();
                if work.is_none() {
                    if ends() {
                        break;
                    }
                    let left = self.idle.saturating_sub(idle_since.elapsed());
                    if left.is_zero() {
                        let rested = &seat.state;
                        if rested
                            .compare_exchange(RESTING, GONE, SeqCst, SeqCst)
                            .is_ok()
                        {
                            return;
                        }
                    } else {
                        thread::park_timeout(left);
                    }
                }
                seat.state.store(BUSY, SeqCst);
            }
            match work {
                Some(Work::Job(letter)) => {
                    self.run_job(*letter, seat.id);
                    idle_since = Instant::now();
                }
                Some(Work::Chore(chore)) => {
                    let _ = catch_unwind(AssertUnwindSafe(chore));
                }
                None => {}
            }
        }
        seat.state.store(GONE, SeqCst);
    }

    fn run_job(&self, letter: Letter, thread: u64) {
        let Letter { job, progress } = letter;
        progress.store(thread, SeqCst);
        self.started.fetch_add(1, SeqCst);
        if catch_unwind(AssertUnwindSafe(job.run)).is_err() {
            log::error!("a preview job panicked"); // the panic hook has logged the details
        }
        if job.cancel.is_cancelled() {
            self.cancelled.fetch_add(1, SeqCst);
        }
        progress.store(ENDED, SeqCst);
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
        let mut pool = Pool::new("bex-test-pool", 1, false, WAIT);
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
        let mut pool = Pool::new("bex-test-deaf", 1, false, WAIT);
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
        let mut pool = Pool::new("bex-test-end", 2, false, Duration::from_millis(30));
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

    #[test]
    fn nothing_is_forgotten() {
        assert!(AtomicCell::<Option<Box<Letter>>>::is_lock_free());
        // Posted at every moment of a worker's way to rest, awake and gone. A wake that is missed leaves it lying.
        for idle in [Duration::from_micros(50), WAIT] {
            let mut pool = Pool::new("bex-test-race", 2, false, idle);
            let (tx, rx) = channel();
            let mut spin = 0u32;
            for i in 0..20_000 {
                let sender = tx.clone();
                if i % 3 == 0 {
                    pool.chore(move || sender.send(i).unwrap());
                } else {
                    pool.put(
                        [Lane::Open, Lane::Full][i % 2],
                        job(move |_| sender.send(i).unwrap()),
                    );
                }
                assert_eq!(rx.recv_timeout(WAIT), Ok(i));
                spin = (spin * 7 + 3) % 1000;
                for _ in 0..spin {
                    std::hint::spin_loop();
                }
            }
            assert_eq!(pool.counts().replaced, 0);
            assert!(pool.threads() <= 2);
        }
    }

    #[test]
    fn a_flood_ends_with_the_newest() {
        let mut pool = Pool::new("bex-test-flood", 2, false, WAIT);
        let (tx, rx) = channel();
        for round in 0..300 {
            for i in 0..=50 {
                let tx = tx.clone();
                pool.put(Lane::Open, job(move |_| tx.send((round, i)).unwrap()));
            }
            while rx.recv_timeout(WAIT).unwrap() != (round, 50) {}
        }
        let counts = pool.counts();
        assert_eq!(counts.started + counts.replaced, 300 * 51);
    }
}
