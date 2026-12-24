//! Threads that work through folders and find more folders while they do.
//!
//! One shared list with a lock. Reading a folder takes a hundred times longer than taking one off the list, so nothing
//! cleverer would be faster. Threads start when there is work for them and end with it. Nobody ever waits for them:
//! one that is stuck in a call to a dead server ends when that call does.
//!
//! There are as many of them as cores, and on a fast disk they are busy all the time, so they give way to the window.
//! Measured twice on four cores of a busy machine: a step of a resize during a scan took 13 to 14 ms instead of 44 to 55.
//! The scan took a tenth longer in one series, 40 % in another. A priority only one lower helped less; one thread less
//! instead helped as much in one of the two rounds and much less in the other.

use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    thread,
};

use bex_core::{error::Result, job::Cancel};
use parking_lot::{Condvar, Mutex, MutexGuard};

/// What one thread does with the jobs it gets.
pub(crate) trait Visit<J> {
    /// Does a job. Jobs put in `found` are done later, by any thread.
    fn visit(&mut self, job: J, found: &mut Vec<J>);

    /// There is nothing to do at the moment, and maybe not any more.
    fn idle(&mut self) {}
}

/// Which jobs are done before all others, in the order in which they were found. Of the others the newest is next, which
/// keeps the list short.
type IsUrgent<J> = dyn Fn(&J) -> bool + Send + Sync;

pub(crate) struct Walk<J>(Arc<Shared<J>>);

type MakeVisitor<J> = dyn Fn() -> Box<dyn Visit<J>> + Send + Sync;

struct Shared<J> {
    name: &'static str,
    most: usize,
    is_urgent: Box<IsUrgent<J>>,
    cancel: Cancel,
    visitor: Box<MakeVisitor<J>>,
    /// Called every time all jobs are done.
    done: Box<dyn Fn() + Send + Sync>,
    queue: Mutex<Queue<J>>,
    wake: Condvar,
}

struct Queue<J> {
    urgent: VecDeque<J>,
    others: Vec<J>,
    threads: usize,
    /// Threads that are waiting for a job.
    waiting: usize,
    /// Threads that are doing one.
    busy: usize,
    started: usize,
}

impl<J> Queue<J> {
    fn put(&mut self, jobs: impl IntoIterator<Item = J>, is_urgent: &IsUrgent<J>) {
        for job in jobs {
            if is_urgent(&job) {
                self.urgent.push_back(job);
            } else {
                self.others.push(job);
            }
        }
    }

    fn take(&mut self) -> Option<J> {
        self.urgent.pop_front().or_else(|| self.others.pop())
    }
}

impl<J: Send + 'static> Walk<J> {
    /// Nothing runs before the first job is added. Threads are called `name-1` and so on.
    pub fn new<V: Visit<J> + 'static>(
        name: &'static str,
        most: usize,
        is_urgent: impl Fn(&J) -> bool + Send + Sync + 'static,
        cancel: Cancel,
        visitor: impl Fn() -> V + Send + Sync + 'static,
        done: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Shared {
            name,
            most: most.max(1),
            is_urgent: Box::new(is_urgent),
            cancel,
            visitor: Box::new(move || Box::new(visitor())),
            done: Box::new(done),
            queue: Mutex::new(Queue {
                urgent: VecDeque::new(),
                others: Vec::new(),
                threads: 0,
                waiting: 0,
                busy: 0,
                started: 0,
            }),
            wake: Condvar::new(),
        }))
    }

    /// Adds jobs. Fails if no thread can be started, which happens when the system is out of memory.
    pub fn add(&self, jobs: impl IntoIterator<Item = J>) -> Result<()> {
        let mut queue = self.0.queue.lock();
        queue.put(jobs, &*self.0.is_urgent);
        self.0.call_threads(&mut queue)
    }

    /// Whether a thread is doing something.
    pub fn is_busy(&self) -> bool {
        self.0.queue.lock().busy > 0
    }
}

impl<J: Send + 'static> Shared<J> {
    /// Wakes or starts as many threads as there are jobs.
    fn call_threads(self: &Arc<Self>, queue: &mut Queue<J>) -> Result<()> {
        let jobs = queue.urgent.len() + queue.others.len();
        if jobs > 0 && queue.waiting > 0 {
            if jobs == 1 {
                self.wake.notify_one();
            } else {
                self.wake.notify_all();
            }
        }
        // One at a time: each new thread starts the next one if there is still work.
        if jobs > queue.waiting && queue.threads < self.most {
            let shared = self.clone();
            let spawned = thread::Builder::new()
                .name(format!("{}-{}", self.name, queue.started % self.most + 1))
                .spawn(move || shared.run());
            match spawned {
                Ok(_) => {
                    queue.threads += 1;
                    queue.started += 1;
                }
                Err(e) if queue.threads == 0 => return Err(e.into()),
                Err(e) => log::warn!("can't start another {} thread: {e}", self.name),
            }
        }
        Ok(())
    }

    fn run(self: Arc<Self>) {
        bex_platform::process::give_way();
        let mut visitor = (self.visitor)();
        let mut found = Vec::new();
        let mut queue = self.queue.lock();
        let mut told = true;
        loop {
            if self.cancel.is_cancelled() {
                queue.urgent.clear();
                queue.others.clear();
                break;
            }
            if let Some(job) = queue.take() {
                queue.busy += 1;
                let _ = self.call_threads(&mut queue);
                MutexGuard::unlocked(&mut queue, || {
                    let work = AssertUnwindSafe(|| visitor.visit(job, &mut found));
                    if catch_unwind(work).is_err() {
                        log::error!("a job on {} panicked", self.name); // the panic hook has logged the details
                        visitor = (self.visitor)();
                    }
                });
                queue.busy -= 1;
                queue.put(found.drain(..), &*self.is_urgent);
                told = false;
                continue;
            }
            if !std::mem::replace(&mut told, true) {
                MutexGuard::unlocked(&mut queue, || visitor.idle());
                continue; // something may have come in meanwhile
            }
            if queue.busy == 0 {
                break;
            }
            queue.waiting += 1;
            self.wake.wait(&mut queue);
            queue.waiting -= 1;
        }
        queue.threads -= 1;
        let last = queue.threads == 0;
        if !last && queue.busy == 0 {
            self.wake.notify_all(); // the others are waiting for something that won't come
        }
        drop(queue);
        drop(visitor);
        if last && !self.cancel.is_cancelled() {
            (self.done)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::{
        collections::BTreeSet,
        sync::{
            atomic::{AtomicUsize, Ordering::SeqCst},
            mpsc::channel,
        },
        time::Duration,
    };

    const WAIT: Duration = Duration::from_secs(10);

    /// Numbers from 1: each finds two more, like a tree of folders.
    struct Double {
        seen: Arc<Mutex<Vec<u32>>>,
        idle: Arc<AtomicUsize>,
        end: u32,
        panics: bool,
    }

    impl Visit<u32> for Double {
        fn visit(&mut self, job: u32, found: &mut Vec<u32>) {
            self.seen.lock().push(job);
            if self.panics && job == 5 {
                panic!("on purpose");
            }
            found.extend([job * 2, job * 2 + 1].into_iter().filter(|n| *n < self.end));
        }

        fn idle(&mut self) {
            self.idle.fetch_add(1, SeqCst);
        }
    }

    fn walk(threads: usize, first: u32, end: u32, panics: bool) -> Vec<u32> {
        let (seen, idle) = <(Arc<Mutex<Vec<u32>>>, Arc<AtomicUsize>)>::default();
        let (tx, rx) = channel();
        let visitor = {
            let (seen, idle) = (seen.clone(), idle.clone());
            move || Double {
                seen: seen.clone(),
                idle: idle.clone(),
                end,
                panics,
            }
        };
        let done = move || tx.send(()).unwrap();
        let is_urgent = move |job: &u32| *job < first;
        let walk = Walk::new("bex-test", threads, is_urgent, Cancel::new(), visitor, done);
        walk.add([1]).unwrap();
        rx.recv_timeout(WAIT).unwrap();
        assert!(!walk.is_busy() && idle.load(SeqCst) > 0);
        assert!(rx.try_recv().is_err(), "done once");
        let seen = std::mem::take(&mut *seen.lock());
        // And again, after all threads have ended.
        walk.add([end]).unwrap();
        rx.recv_timeout(WAIT).unwrap();
        seen
    }

    #[test]
    fn everything_once() {
        for threads in [1, 2, 8] {
            for first in [0, 64, 5000] {
                let seen = walk(threads, first, 5000, false);
                assert_eq!(seen.len(), 4999);
                assert_eq!(seen.into_iter().collect::<BTreeSet<_>>().len(), 4999);
            }
        }
    }

    #[test]
    fn order() {
        assert_eq!(walk(1, 8, 8, false), [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(walk(1, 0, 8, false), [1, 3, 7, 6, 2, 5, 4]);
        assert_eq!(walk(1, 4, 8, false), [1, 2, 3, 7, 6, 5, 4]);
    }

    #[test]
    fn a_panic_costs_one_job() {
        let seen = walk(4, 100, 100, true);
        assert!(seen.contains(&99) && !seen.contains(&10) && !seen.contains(&11));
    }

    #[test]
    fn cancelling_ends_the_threads() {
        let (cancel, seen) = (Cancel::new(), Arc::new(Mutex::default()));
        let visitor = {
            let seen = seen.clone();
            move || Double {
                seen: seen.clone(),
                idle: Arc::default(),
                end: u32::MAX / 2,
                panics: false,
            }
        };
        let walk = Walk::new(
            "bex-test",
            4,
            |_| true,
            cancel.clone(),
            visitor,
            || panic!("was not done"),
        );
        walk.add([1]).unwrap();
        while seen.lock().len() < 1000 {
            thread::yield_now();
        }
        cancel.cancel();
        let start = std::time::Instant::now();
        while walk.0.queue.lock().threads > 0 {
            assert!(start.elapsed() < WAIT);
            thread::yield_now();
        }
    }
}
