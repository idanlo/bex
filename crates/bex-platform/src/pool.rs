//! Threads for the shell: the newest request first, and a replacement for a thread that hangs.
//!
//! `bex_core::worker::Worker` is the thread for everything else. The shell needs three things more. Its objects want a
//! COM apartment that handles window messages while it waits. What a person looks at now is always the newest request,
//! so older ones wait. And much of the work is done by code of other programs, which may never come back.

use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    error::{Error, Result},
    worker::Worker,
};
use parking_lot::{Mutex, MutexGuard};

#[cfg(not(windows))]
use plain::{Apartment, Waker};

#[cfg(windows)]
use crate::win::shell::apartment::{Apartment, Waker};

use crate::Reply;

type Job = Box<dyn FnOnce() + Send>;

/// More requests than this can't all be for something visible. The oldest is then given up.
const MOST_WAITING: usize = 1024;

/// Threads that hang and are not waited for any more. Beyond this, replacing them would only pile them up.
const MOST_ABANDONED: usize = 8;

/// When a job gets its turn. Within each, the newest goes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// Quick, or asked for by many rows at once.
    First,
    /// For one item.
    Next,
    /// Slow. Waits until there is nothing else.
    Last,
}

/// One or a few threads that share a queue. They start with the first job and stay, asleep.
pub struct Pool(Arc<Shared>);

/// What a thread keeps until it ends, such as a window.
type Kept = Box<dyn std::any::Any>;

struct Shared {
    name: &'static str,
    threads: usize,
    /// A job that takes longer is taken for hung.
    limit: Duration,
    /// Runs once on each thread, when it has nothing to do for the first time.
    when_idle: Option<fn() -> Kept>,
    state: Mutex<State>,
    watchdog: Worker,
}

#[derive(Default)]
struct State {
    waiting: [VecDeque<Job>; 3],
    members: Vec<Member>,
    started: u64,
    abandoned: usize,
    watched: bool,
    closed: bool,
}

struct Member {
    id: u64,
    waker: Waker,
    /// Set while it works.
    since: Option<Instant>,
    asleep: bool,
}

impl Pool {
    /// A pool without threads yet. `limit` is how long a job may take before its thread is replaced.
    pub fn new(name: &'static str, threads: usize, limit: Duration) -> Self {
        Self::with_idle_hook(name, threads, limit, None)
    }

    /// The same with something to do once on each thread, when it has no work for the first time.
    pub fn with_idle_hook(
        name: &'static str,
        threads: usize,
        limit: Duration,
        when_idle: Option<fn() -> Kept>,
    ) -> Self {
        Self(Arc::new(Shared {
            name,
            threads,
            limit,
            when_idle,
            state: Mutex::default(),
            watchdog: Worker::new("bex-watchdog"),
        }))
    }

    /// Runs a job as soon as it is its turn. Returns at once.
    pub fn post(&self, turn: Turn, job: impl FnOnce() + Send + 'static) {
        let mut state = self.0.state.lock();
        let waiting = &mut state.waiting[turn as usize];
        waiting.push_back(Box::new(job));
        let given_up = (waiting.len() > MOST_WAITING)
            .then(|| waiting.pop_front())
            .flatten();
        self.0.staff(&mut state);
        drop(state);
        drop(given_up); // answers its caller, who may post again: not under the lock
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let mut state = self.0.state.lock();
        state.closed = true;
        let jobs = std::mem::take(&mut state.waiting);
        for member in &state.members {
            member.waker.wake();
        }
        drop(state);
        drop(jobs);
    }
}

impl Shared {
    /// Wakes or starts a thread for a job that was just added.
    fn staff(self: &Arc<Self>, state: &mut State) {
        if let Some(member) = state.members.iter_mut().find(|m| m.asleep) {
            member.asleep = false;
            member.waker.wake();
        } else if state.members.len() < self.threads {
            self.start(state);
        }
    }

    fn start(self: &Arc<Self>, state: &mut State) {
        state.started += 1;
        let id = state.started;
        let name = if self.threads == 1 {
            self.name.into()
        } else {
            format!("{}-{id}", self.name)
        };
        let waker = Waker::new();
        let (shared, own) = (self.clone(), waker.clone());
        match thread::Builder::new()
            .name(name)
            .spawn(move || shared.run(id, own))
        {
            Ok(_) => state.members.push(Member {
                id,
                waker,
                since: None,
                asleep: false,
            }),
            // The next job tries again. This only happens when the system is out of memory or threads.
            Err(e) => log::error!("can't start thread {}: {e}", self.name),
        }
    }

    fn run(self: Arc<Self>, id: u64, waker: Waker) {
        let apartment = Apartment::enter(waker);
        let mut kept: Option<Kept> = None;
        loop {
            let mut state = self.state.lock();
            let closed = state.closed;
            let Some(at) = state.members.iter().position(|m| m.id == id) else {
                // It hung, came back after all, and has been replaced.
                state.abandoned -= 1;
                break;
            };
            if closed {
                state.members.swap_remove(at);
                break;
            }
            let job = state.waiting.iter_mut().find_map(VecDeque::pop_back);
            let Some(job) = job else {
                state.members[at].asleep = true;
                drop(state);
                if let (None, Some(hook)) = (&kept, self.when_idle) {
                    kept = Some(hook());
                }
                apartment.sleep(None);
                continue;
            };
            state.members[at].since = Some(Instant::now());
            state.members[at].asleep = false;
            self.watch(&mut state, self.limit);
            drop(state);
            if catch_unwind(AssertUnwindSafe(job)).is_err() {
                log::error!("a job on {} panicked", self.name); // the panic hook has logged the details
            }
            apartment.handle_messages();
            if let Some(me) = self.state.lock().members.iter_mut().find(|m| m.id == id) {
                me.since = None;
            }
        }
        drop(kept);
    }

    /// Looks after the threads once, later. Nothing ticks while there is no work.
    fn watch(self: &Arc<Self>, state: &mut MutexGuard<'_, State>, after: Duration) {
        if !state.watched {
            state.watched = true;
            let shared = self.clone();
            self.watchdog.post_after(after, move || shared.check());
        }
    }

    fn check(self: &Arc<Self>) {
        let mut state = self.state.lock();
        state.watched = false;
        let limit = self.limit;
        let hangs = |m: &Member| m.since.is_some_and(|since| since.elapsed() >= limit);
        while state.abandoned < MOST_ABANDONED
            && let Some(at) = state.members.iter().position(hangs)
        {
            log::warn!("{} hangs, starting another thread", self.name);
            state.members.swap_remove(at);
            state.abandoned += 1;
        }
        let waiting: usize = state.waiting.iter().map(VecDeque::len).sum();
        for _ in state.members.len()..self.threads.min(state.members.len() + waiting) {
            self.start(&mut state);
        }
        if state.members.iter().any(|m| m.since.is_some() && !hangs(m)) {
            self.watch(&mut state, limit / 2);
        }
    }
}

/// The way to answer one request, exactly once.
///
/// Clones share it: the first answer counts. If all are dropped without one, the request was given up, and that is the
/// answer. So whoever asked never waits for nothing.
pub struct Answer<T>(Arc<Unanswered<T>>);

struct Unanswered<T>(Mutex<Option<Reply<T>>>);

impl<T> Clone for Answer<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Answer<T> {
    pub fn new(reply: Reply<T>) -> Self {
        Self(Arc::new(Unanswered(Mutex::new(Some(reply)))))
    }

    /// Answers, unless that has happened.
    pub fn send(&self, result: Result<T>) {
        let reply = self.0.0.lock().take(); // not called under the lock
        if let Some(reply) = reply {
            reply(result);
        }
    }
}

impl<T> Drop for Unanswered<T> {
    fn drop(&mut self) {
        if let Some(reply) = self.0.get_mut().take() {
            reply(Err(if thread::panicking() {
                Error::other("the request failed inside Bex, see the log")
            } else {
                Error::cancelled()
            }));
        }
    }
}

/// Waiting without Windows.
#[cfg(not(windows))]
mod plain {
    use std::{sync::Arc, time::Duration};

    use parking_lot::{Condvar, Mutex};

    #[derive(Clone, Default)]
    pub struct Waker(Arc<(Mutex<bool>, Condvar)>);

    impl Waker {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn wake(&self) {
            *self.0.0.lock() = true;
            self.0.1.notify_one();
        }
    }

    pub struct Apartment(Waker);

    impl Apartment {
        pub fn enter(waker: Waker) -> Self {
            Self(waker)
        }

        pub fn sleep(&self, at_most: Option<Duration>) {
            let (woken, condition) = &*self.0.0;
            let mut woken = woken.lock();
            if !*woken {
                match at_most {
                    Some(time) => _ = condition.wait_for(&mut woken, time),
                    None => condition.wait(&mut woken),
                }
            }
            *woken = false;
        }

        pub fn handle_messages(&self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        mpsc::{Receiver, Sender, channel},
    };

    const WAIT: Duration = Duration::from_secs(10);

    /// A pool whose only thread is busy until the sender is used or dropped.
    fn busy(limit: Duration) -> (Pool, Sender<()>) {
        let pool = Pool::new("bex-test-pool", 1, limit);
        let (go, wait) = channel::<()>();
        let (started, up) = channel();
        pool.post(Turn::First, move || {
            started.send(()).unwrap();
            let _ = wait.recv();
        });
        up.recv_timeout(WAIT).unwrap();
        (pool, go)
    }

    fn all<T>(from: &Receiver<T>, count: usize) -> Vec<T> {
        (0..count)
            .map(|_| from.recv_timeout(WAIT).unwrap())
            .collect()
    }

    #[test]
    fn newest_first_and_by_turn() {
        let (pool, go) = busy(WAIT);
        let (tx, rx) = channel();
        for (turn, name) in [
            (Turn::Last, 'a'),
            (Turn::Next, 'b'),
            (Turn::First, 'c'),
            (Turn::Last, 'd'),
            (Turn::Next, 'e'),
            (Turn::First, 'f'),
        ] {
            let tx = tx.clone();
            pool.post(turn, move || tx.send(name).unwrap());
        }
        go.send(()).unwrap();
        assert_eq!(all(&rx, 6), ['f', 'c', 'e', 'b', 'd', 'a']);
    }

    #[test]
    fn old_requests_are_given_up_and_told_so() {
        let (pool, go) = busy(WAIT);
        let (tx, rx) = channel();
        for i in 0..MOST_WAITING + 3 {
            let tx = tx.clone();
            let answer = Answer::new(Box::new(move |result| tx.send((i, result)).unwrap()));
            pool.post(Turn::Next, move || answer.send(Ok(())));
        }
        for i in 0..3 {
            let (which, result) = rx.recv_timeout(WAIT).unwrap();
            assert!(which == i && result.unwrap_err().is_cancelled());
        }
        go.send(()).unwrap();
        assert!(
            all(&rx, MOST_WAITING)
                .iter()
                .all(|(_, result)| result.is_ok())
        );
    }

    #[test]
    fn a_thread_that_hangs_is_replaced() {
        let (pool, go) = busy(Duration::from_millis(50));
        let (tx, rx) = channel();
        let sent = tx.clone();
        pool.post(Turn::First, move || sent.send(1).unwrap());
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), 1, "while the first hangs");
        // The first one comes back, notices, and ends. The pool goes on.
        drop(go);
        let start = Instant::now();
        while pool.0.state.lock().abandoned > 0 {
            assert!(start.elapsed() < WAIT);
            thread::sleep(Duration::from_millis(5));
        }
        pool.post(Turn::First, move || tx.send(2).unwrap());
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), 2);
        assert_eq!(pool.0.state.lock().members.len(), 1);
    }

    #[test]
    fn two_threads_work_at_the_same_time() {
        let pool = Pool::new("bex-test-pool", 2, WAIT);
        let (tx, rx) = channel();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        for _ in 0..2 {
            let (tx, barrier) = (tx.clone(), barrier.clone());
            pool.post(Turn::Next, move || {
                barrier.wait();
                tx.send(thread::current().id()).unwrap();
            });
        }
        let ids = all(&rx, 2);
        assert_ne!(ids[0], ids[1]);
        for _ in 0..50 {
            let tx = tx.clone();
            pool.post(Turn::Next, move || tx.send(thread::current().id()).unwrap());
        }
        assert!(all(&rx, 50).iter().all(|id| ids.contains(id)));
    }

    #[test]
    fn survives_a_panic_and_answers() {
        let pool = Pool::new("bex-test-pool", 1, WAIT);
        let (tx, rx) = channel();
        let sent = tx.clone();
        let answer = Answer::<()>::new(Box::new(move |result| sent.send(result).unwrap()));
        pool.post(Turn::First, move || {
            let _answer = answer;
            panic!("on purpose");
        });
        let result = rx.recv_timeout(WAIT).unwrap().unwrap_err();
        assert!(!result.is_cancelled());
        pool.post(Turn::First, move || tx.send(Ok(())).unwrap());
        assert!(rx.recv_timeout(WAIT).unwrap().is_ok());
    }

    #[test]
    fn ends_with_its_owner() {
        static HOOKS: AtomicUsize = AtomicUsize::new(0);
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                HOOKS.fetch_sub(1, Relaxed);
            }
        }
        let hook = || {
            HOOKS.fetch_add(1, Relaxed);
            Box::new(Guard) as Kept
        };
        let until = |count| {
            let start = Instant::now();
            while HOOKS.load(Relaxed) != count {
                assert!(start.elapsed() < WAIT);
                thread::sleep(Duration::from_millis(2));
            }
        };
        let pool = Pool::with_idle_hook("bex-test-pool", 1, WAIT, Some(hook));
        pool.post(Turn::First, || {});
        until(1);
        pool.post(Turn::First, || {});
        thread::sleep(Duration::from_millis(20));
        assert_eq!(HOOKS.load(Relaxed), 1, "once per thread");
        drop(pool);
        until(0);
    }

    #[test]
    fn one_answer_only() {
        let (tx, rx) = channel();
        let answer = Answer::new(Box::new(move |result: Result<i32>| {
            tx.send(result.unwrap()).unwrap()
        }));
        let other = answer.clone();
        other.send(Ok(1));
        answer.send(Ok(2));
        drop((answer, other));
        assert_eq!(rx.iter().collect::<Vec<_>>(), [1]);
    }
}
