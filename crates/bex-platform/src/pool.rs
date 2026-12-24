//! Threads for the shell: the newest request first, and a replacement for a thread that hangs.
//!
//! `bex_core::worker::Worker` is the thread for everything else. The shell needs three things more. Its objects want a
//! COM apartment that handles window messages while it waits. What a person looks at now is always the newest request,
//! so older ones wait. And much of the work is done by code of other programs, which may never come back.
//!
//! Whoever posts never runs any of it, not even the answer to a request that is given up: they may hold a lock that the
//! answer needs.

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
use parking_lot::Mutex;

#[cfg(not(windows))]
use plain::{Apartment, Waker};

#[cfg(windows)]
use crate::win::shell::apartment::{Apartment, Waker};

use crate::Reply;

struct Job {
    run: Box<dyn FnOnce() + Send>,
    instead: Option<Instead>,
}

/// What to do when a job brings no answer. On a thread that may not be used for long, and may be no apartment.
type Instead = Box<dyn FnOnce(Lost) + Send>;

/// Why a job brings no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// It takes longer than the limit and isn't waited for any more. It may still come back.
    Hangs,
    /// It didn't start: all threads hang, and there are too many of those already for another one.
    NoThread,
    /// It panicked.
    Panicked,
}

impl Lost {
    /// The answer for whoever asked.
    #[cfg_attr(not(windows), allow(dead_code))] // the tests on other systems only look at the reason
    pub fn error(self) -> Error {
        Error::other(match self {
            Self::Hangs | Self::NoThread => "a program that Windows asked does not respond",
            Self::Panicked => "the request failed inside Bex, see the log",
        })
    }
}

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
    /// Dropping these answers whoever asked, so one of our threads has to do it.
    given_up: Vec<Job>,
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
    /// For the job it works on.
    instead: Option<Instead>,
    asleep: bool,
}

impl Member {
    fn hangs(&self, now: Instant, limit: Duration) -> bool {
        self.since
            .is_some_and(|since| now.duration_since(since) >= limit)
    }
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
        self.put(
            turn,
            Job {
                run: Box::new(job),
                instead: None,
            },
        );
    }

    /// The same for a job that somebody waits for. `instead` runs if it hangs, can't start or panics.
    ///
    /// Neither runs when the job is given up because too many newer ones came. Both are dropped then, which answers an
    /// [`Answer`] with `Cancelled`.
    pub fn post_or(
        &self,
        turn: Turn,
        job: impl FnOnce() + Send + 'static,
        instead: impl FnOnce(Lost) + Send + 'static,
    ) {
        self.put(
            turn,
            Job {
                run: Box::new(job),
                instead: Some(Box::new(instead)),
            },
        );
    }

    fn put(&self, turn: Turn, job: Job) {
        let mut state = self.0.state.lock();
        let waiting = &mut state.waiting[turn as usize];
        waiting.push_back(job);
        if waiting.len() > MOST_WAITING
            && let Some(oldest) = waiting.pop_front()
        {
            state.given_up.push(oldest);
        }
        self.0.staff(&mut state);
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let mut state = self.0.state.lock();
        state.closed = true;
        let waiting = std::mem::take(&mut state.waiting);
        let given_up = std::mem::take(&mut state.given_up);
        for member in &state.members {
            member.waker.wake();
        }
        drop(state);
        if !given_up.is_empty() || waiting.iter().any(|jobs| !jobs.is_empty()) {
            self.0.watchdog.post(move || drop((waiting, given_up)));
        }
    }
}

impl Shared {
    /// Runs code of others, which may panic.
    fn guarded(&self, code: impl FnOnce()) -> bool {
        let good = catch_unwind(AssertUnwindSafe(code)).is_ok();
        if !good {
            log::error!("a job on {} panicked", self.name); // the panic hook has logged the details
        }
        good
    }

    /// Wakes or starts a thread for a job that was just added.
    fn staff(self: &Arc<Self>, state: &mut State) {
        let now = Instant::now();
        if let Some(member) = state.members.iter_mut().find(|m| m.asleep) {
            member.asleep = false;
            member.waker.wake();
        } else if state.members.len() < self.threads {
            self.start(state);
        } else if state.members.iter().all(|m| m.hangs(now, self.limit)) {
            self.watch(state, Duration::ZERO); // which finds a thread for it, or says that there is none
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
                instead: None,
                asleep: false,
            }),
            Err(e) => {
                // This only happens when the system is out of memory or threads.
                log::error!("can't start thread {}: {e}", self.name);
                self.watch(state, self.limit); // tries again
            }
        }
    }

    fn run(self: Arc<Self>, id: u64, waker: Waker) {
        let apartment = Apartment::enter(waker);
        let mut kept: Option<Kept> = None;
        loop {
            let mut state = self.state.lock();
            let Some(at) = state.members.iter().position(|m| m.id == id) else {
                // It hung, came back after all, and has been replaced. That makes room to replace another one.
                state.abandoned -= 1;
                drop(state);
                self.look_after();
                break;
            };
            if state.closed {
                state.members.swap_remove(at);
                break;
            }
            let given_up = std::mem::take(&mut state.given_up);
            if !given_up.is_empty() {
                drop(state);
                for job in given_up {
                    self.guarded(move || drop(job));
                }
                continue;
            }
            let job = state.waiting.iter_mut().find_map(VecDeque::pop_back);
            let Some(Job { run, instead }) = job else {
                state.members[at].asleep = true;
                drop(state);
                if let (None, Some(hook)) = (&kept, self.when_idle) {
                    kept = Some(hook());
                }
                apartment.sleep(None);
                continue;
            };
            let me = &mut state.members[at];
            me.since = Some(Instant::now());
            me.asleep = false;
            me.instead = instead;
            self.watch(&mut state, self.limit);
            drop(state);
            let good = self.guarded(run);
            apartment.handle_messages();
            let instead = {
                let mut state = self.state.lock();
                let me = state.members.iter_mut().find(|m| m.id == id);
                me.and_then(|me| {
                    me.since = None;
                    me.instead.take()
                })
            };
            // Not under the lock, as dropping it can answer, too.
            self.guarded(move || {
                if let Some(instead) = instead
                    && !good
                {
                    instead(Lost::Panicked);
                }
            });
        }
        drop(kept);
    }

    /// Looks after the threads once, later. Nothing ticks while there is no work.
    fn watch(self: &Arc<Self>, state: &mut State, after: Duration) {
        if !state.watched {
            state.watched = true;
            let shared = self.clone();
            self.watchdog.post_after(after, move || {
                shared.state.lock().watched = false;
                shared.look_after();
            });
        }
    }

    /// Replaces threads that hang, and answers whoever would wait for nothing.
    fn look_after(self: &Arc<Self>) {
        let mut lost: Vec<(Instead, Lost)> = Vec::new();
        let mut unused = Vec::new();
        let mut state = self.state.lock();
        if state.closed {
            return;
        }
        let now = Instant::now();
        let hangs = |member: &Member| member.hangs(now, self.limit);
        for member in state.members.iter_mut().filter(|m| hangs(m)) {
            lost.extend(member.instead.take().map(|instead| (instead, Lost::Hangs)));
        }
        while state.abandoned < MOST_ABANDONED
            && let Some(at) = state.members.iter().position(hangs)
        {
            log::warn!("{} hangs, starting another thread", self.name);
            state.members.swap_remove(at);
            state.abandoned += 1;
        }
        if state.members.len() >= self.threads && state.members.iter().all(hangs) {
            for job in state.waiting.iter_mut().flat_map(std::mem::take) {
                lost.extend(job.instead.map(|instead| (instead, Lost::NoThread)));
                unused.push(job.run);
            }
            log::warn!("all threads of {} hang", self.name);
        }
        let jobs = state.waiting.iter().map(VecDeque::len).sum::<usize>() + state.given_up.len();
        for _ in state.members.len()..self.threads.min(state.members.len() + jobs) {
            self.start(&mut state);
        }
        let left = |since: Instant| self.limit.saturating_sub(now.duration_since(since));
        let working = state.members.iter().filter(|m| !hangs(m));
        if let Some(next) = working.filter_map(|m| m.since).map(left).min() {
            self.watch(&mut state, next);
        }
        drop(state);
        self.guarded(move || drop(unused));
        for (instead, why) in lost {
            self.guarded(move || instead(why));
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
        assert!(rx.try_recv().is_err(), "nothing is answered while asking");
        go.send(()).unwrap();
        for i in 0..3 {
            let (which, result) = rx.recv_timeout(WAIT).unwrap();
            assert!(which == i && result.unwrap_err().is_cancelled());
        }
        assert!(
            all(&rx, MOST_WAITING)
                .iter()
                .all(|(_, result)| result.is_ok())
        );
    }

    /// Whoever asks may hold a lock that the answer needs.
    #[test]
    fn answers_never_come_on_the_thread_that_asks() {
        let (tx, rx) = channel();
        let ask = |pool: &Pool| {
            let tx = tx.clone();
            let answer = Answer::<()>::new(Box::new(move |result| {
                tx.send((thread::current().id(), result)).unwrap();
            }));
            pool.post(Turn::Next, move || answer.send(Ok(())));
        };
        let me = thread::current().id();
        let (pool, go) = busy(WAIT);
        (0..MOST_WAITING + 100).for_each(|_| ask(&pool));
        drop(go);
        let answers = all(&rx, MOST_WAITING + 100);
        assert!(answers.iter().all(|(thread, _)| *thread != me));
        assert_eq!(answers.iter().filter(|(_, r)| r.is_err()).count(), 100);

        let (pool, go) = busy(WAIT);
        (0..3).for_each(|_| ask(&pool));
        drop(pool); // which gives up what is still waiting
        let answers = all(&rx, 3);
        assert!(answers.iter().all(|(id, r)| *id != me && r.is_err()));
        drop(go);
    }

    #[test]
    fn whoever_waits_for_a_job_that_hangs_is_told() {
        let pool = Pool::new("bex-test-pool", 1, Duration::from_millis(50));
        let (tx, rx) = channel();
        let (go, wait) = channel::<()>();
        let told = tx.clone();
        let hang = move || _ = wait.recv();
        pool.post_or(Turn::First, hang, move |why| told.send(why).unwrap());
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), Lost::Hangs);
        let told = tx.clone();
        pool.post_or(
            Turn::First,
            || panic!("on purpose"),
            move |why| told.send(why).unwrap(),
        );
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), Lost::Panicked);
        let told = tx.clone();
        pool.post_or(Turn::First, || {}, move |why| told.send(why).unwrap());
        drop((go, tx));
        assert_eq!(rx.iter().count(), 0, "nobody is told about a good one");
    }

    /// When even the last thread hangs, nobody waits for nothing, and the first one that comes back is of use again.
    #[test]
    fn a_pool_recovers_from_too_many_that_hang() {
        let pool = Pool::new("bex-test-pool", 2, Duration::from_millis(30));
        let (tx, rx) = channel();
        let post = |job: Box<dyn FnOnce() + Send>| {
            let told = tx.clone();
            pool.post_or(Turn::First, job, move |why| told.send(Err(why)).unwrap());
        };
        let good = || {
            let sent = tx.clone();
            post(Box::new(move || sent.send(Ok(())).unwrap()));
            rx.recv_timeout(WAIT).unwrap()
        };
        let mut hung = Vec::new();
        for _ in 0..MOST_ABANDONED + 2 {
            assert_eq!(good(), Ok(()));
            let (go, wait) = channel::<()>();
            hung.push(go);
            post(Box::new(move || _ = wait.recv()));
            assert_eq!(rx.recv_timeout(WAIT).unwrap(), Err(Lost::Hangs));
        }
        for _ in 0..3 {
            assert_eq!(good(), Err(Lost::NoThread));
        }
        hung.remove(0);
        let start = Instant::now();
        while good() != Ok(()) {
            assert!(start.elapsed() < WAIT, "it never recovers");
            thread::sleep(Duration::from_millis(5));
        }
        drop(hung);
        while pool.0.state.lock().abandoned > 0 {
            assert!(start.elapsed() < WAIT);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(good(), Ok(()));
        assert!(pool.0.state.lock().members.len() <= 2);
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
