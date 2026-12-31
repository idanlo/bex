//! The threads of a job, and what they do next.
//!
//! A job starts with one thread, which looks through folders and helps out when there are none left. It hires more as
//! long as there is work for them. All of them end when nothing is left to do, also when questions are open: an idle
//! Bex has no threads of its own (architecture.md, section 1).

use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    backend::Backend,
    error::{Error, ErrorKind, Reason, Result},
    job::{Cancel, JobCtl, Progress},
    location::{Location, Scheme},
};
use bex_platform::{Owner, Program};

use crate::{
    engine::RunExternal,
    job::{Inner, JobId, Phase},
    journal::Record,
    request::{Answer, Ask, NoUndo, OnConflict, OnError, Outcome, Problem, Question, QuestionId},
    turns::{FolderId, Turns},
    work::{Folder, Item},
};

/// Files from this size on go to the lane for large files.
pub(crate) const LARGE: u64 = 1 << 20;
/// Whoever looks through folders waits when so many items are queued, to keep the memory bounded.
const ENOUGH: usize = 50_000;
/// Problems that are kept for the list. All of them are counted.
const PROBLEMS: usize = 1000;
/// A job that has found a name to be taken this long ago is still comparing names,
const COMPARES: Duration = Duration::from_secs(2);
/// unless something was done since this long ago. Then its progress says more.
const COPIES: Duration = Duration::from_secs(1);
/// Seconds between attempts to reach a server that was lost in the middle of a file.
const PAUSES: &[u64] = &[1, 2, 4, 8];
/// The same once these are used up.
const LAST_PAUSE: u64 = 10;

/// How many files of a job are copied at once.
///
/// Two lanes, because a few large files keep a disk busy and small ones mostly wait for the file system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lanes {
    /// Threads for files under 1 MiB, and for everything that only touches folders. The thread that looks through the
    /// folders helps them once it has seen everything. Of moves within a volume one at a time is done, whatever this
    /// says.
    pub small: usize,
    /// Threads for larger files. 0 means that one thread at a time copies, whatever the size: for disks that have to
    /// seek.
    pub large: usize,
}

impl Lanes {
    pub(crate) const SSD: Self = Self { small: 8, large: 2 };
    pub(crate) const HDD: Self = Self { small: 1, large: 0 };
    /// For S3.
    pub(crate) const NETWORK: Self = Self { small: 4, large: 1 };
    /// For network drives. A small file is little work for this PC and the server, and many round trips in between: with
    /// 1 ms for each, 500 files from a server took 3.3 s with 4 threads, 1.8 with 8 and 1.0 with 16. To a server it takes
    /// [`State::spread`] as well.
    pub(crate) const SHARE: Self = Self {
        small: 16,
        large: 1,
    };
    /// So many threads may add small files to the same folder of a server. That is as many as there were before there
    /// were sixteen: four, and the first thread helped them. In one folder more are no faster, and with four it took two
    /// hundredths longer. Why they must not be more: see [`turns`](crate::turns).
    pub(crate) const ADD_TO_ONE_FOLDER: usize = 5;
}

/// A piece of work for one thread.
pub(crate) enum Work {
    /// One item, whatever comes next for it.
    Item(Box<Item>),
    /// Items that go to Windows or a server in one call.
    Batch(Vec<Item>),
    /// The rest of a folder whose listing broke off.
    List(Arc<Folder>),
    /// Everything in a folder is done. What remains is the folder itself.
    Close(Arc<Folder>),
    /// The person wants to go on without it.
    Skip(Box<Work>),
    /// Things that need an administrator.
    Elevated(Vec<Work>, Owner),
    /// Checks a journal, and plans how to take it back.
    Undo(Record),
    /// Somebody else's work in our list of jobs.
    External(RunExternal),
}

impl Work {
    /// Finding something may add to the totals. As long as there is such work, they are not final.
    fn finds(&self) -> bool {
        match self {
            Self::Item(item) => item.finds(),
            Self::Skip(work) => work.finds(),
            Self::List(_) | Self::Undo(_) | Self::Elevated(..) | Self::External(_) => true,
            Self::Batch(_) | Self::Close(_) => false,
        }
    }

    fn is_large(&self) -> bool {
        matches!(self, Self::Item(item) if item.is_large_copy())
    }

    fn is_rename(&self) -> bool {
        matches!(self, Self::Item(item) if item.is_rename())
    }

    /// Where the server has to add or take away a name for this.
    fn folder(&self) -> FolderId {
        match self {
            Self::Item(item) => item.folder.as_ref().map_or(0, |folder| folder.place),
            Self::Skip(work) => work.folder(),
            _ => 0,
        }
    }

    /// The same with a clean slate for automatic attempts.
    pub fn fresh(mut self) -> Self {
        match &mut self {
            Self::Item(item) => item.tries = 0,
            Self::Batch(items) => items.iter_mut().for_each(|item| item.tries = 0),
            Self::List(folder) | Self::Close(folder) => folder.state.lock().tries = 0,
            _ => {}
        }
        self
    }
}

/// Work that waits for an answer.
pub(crate) struct Open {
    pub id: u64,
    pub ask: Ask,
    pub work: Vec<Work>,
    /// The whole job waits for this one.
    pub stops: bool,
    /// Instead of work, a thread waits for the answer: see [`Inner::ask_and_wait`].
    pub external: bool,
}

impl Open {
    /// Whether it was asked before, about another file at the same place.
    pub fn is_again(&self) -> bool {
        matches!(self.work.as_slice(), [Work::Item(item)] if item.again)
    }

    pub fn public(&self) -> Question {
        Question {
            id: QuestionId(self.id),
            ask: self.ask.clone(),
        }
    }
}

/// Work that is done after everything before it: undoing a move first makes folders, then fills them.
pub(crate) struct Stage {
    pub works: Vec<Work>,
    /// One after the other, in this order.
    pub in_order: bool,
}

pub(crate) struct Later {
    due: Instant,
    order: u64,
    work: Work,
}

impl PartialEq for Later {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Later {}
impl PartialOrd for Later {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Later {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.due, self.order).cmp(&(other.due, other.order))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    /// Looks through folders first. The first thread of a job, and the only one of a small job.
    Lead,
    Small,
    Large,
}

/// The part of a job that threads share, behind one lock that is never held during I/O.
pub(crate) struct State {
    find: Vec<Work>,
    small: Turns<Work>,
    large: VecDeque<Work>,
    /// One at a time: renames in one folder wait for each other in NTFS, and the more there are, the longer. Others have
    /// measured 43 seconds with four threads where one takes 0.6.
    renames: VecDeque<Work>,
    renaming: bool,
    later: BinaryHeap<Reverse<Later>>,
    pub stages: VecDeque<Stage>,
    in_order: bool,

    pub threads: usize,
    /// Those of them that wait for the person.
    asking: usize,
    small_threads: usize,
    large_threads: usize,
    idle: usize,
    /// Pieces of work that threads have in their hands.
    running: usize,
    running_large: usize,
    /// Work that may still add to the totals, queued or running.
    finding: usize,
    pub lanes: Lanes,

    pub questions: Vec<Open>,
    /// For threads that wait for them.
    pub answers: HashMap<u64, Answer>,
    next: u64,
    /// The disk is full or the connection is lost. Nobody starts anything until that question is answered.
    pub halted: bool,
    /// A place that couldn't be reached and is tried again without a question, and how far the job was by then.
    lost: Option<(Location, Progress)>,
    /// Why it couldn't, if it said so.
    lost_why: Option<Reason>,
    /// The S3 places this job works with. They try again by themselves for a while, and say so when they are asked.
    servers: Vec<(Location, Arc<dyn Backend>)>,
    pub on_conflict: OnConflict,
    pub on_error: OnError,

    pub problems: Vec<Problem>,
    pub problem_count: usize,
    pub skipped: u64,
    pub skipped_bytes: u64,
    /// See [`Outcome::going`].
    pub going: Vec<Location>,
    /// By the number of the chosen item.
    pub results: Vec<Option<Location>>,
    pub folders: Vec<Location>,
    /// See [`Outcome::no_undo`].
    pub no_undo: Option<NoUndo>,

    /// How many names were found to be taken.
    compared: u64,
    /// When the last one was.
    compared_at: Option<Instant>,
    /// Somebody lists the folder that things go into, to compare names with it.
    pub lists_names: bool,
    /// When the last item was done.
    pub done_at: Option<Instant>,

    pub waiting: Option<(JobId, Location)>,
    active: Duration,
    since: Option<Instant>,
    pub outcome: Option<Outcome>,
}

impl State {
    pub fn new(on_conflict: OnConflict, on_error: OnError, results: usize) -> Self {
        Self {
            find: Vec::new(),
            small: Turns::new(),
            large: VecDeque::new(),
            renames: VecDeque::new(),
            renaming: false,
            later: BinaryHeap::new(),
            stages: VecDeque::new(),
            in_order: false,
            threads: 1,
            asking: 0,
            small_threads: 0,
            large_threads: 0,
            idle: 0,
            running: 0,
            running_large: 0,
            finding: 0,
            lanes: Lanes::SSD,
            questions: Vec::new(),
            answers: HashMap::new(),
            next: 0,
            halted: false,
            lost: None,
            lost_why: None,
            servers: Vec::new(),
            on_conflict,
            on_error,
            problems: Vec::new(),
            problem_count: 0,
            skipped: 0,
            skipped_bytes: 0,
            going: Vec::new(),
            results: vec![None; results],
            folders: Vec::new(),
            no_undo: None,
            compared: 0,
            compared_at: None,
            lists_names: false,
            done_at: None,
            waiting: None,
            active: Duration::ZERO,
            since: Some(Instant::now()),
            outcome: None,
        }
    }

    pub fn is_over(&self) -> bool {
        self.outcome.is_some()
    }

    /// Whether any thread does more than wait for the person.
    pub fn is_working(&self) -> bool {
        self.threads > self.asking
    }

    pub fn public_phase(&self, ctl: &JobCtl) -> Phase {
        match &self.outcome {
            Some(outcome) if outcome.cancelled => return Phase::Cancelled,
            Some(_) => return Phase::Finished,
            None => {}
        }
        if ctl.is_cancelled() {
            Phase::Stopping
        } else if ctl.is_paused() {
            Phase::Paused
        } else if let Some((behind, at)) = &self.waiting {
            Phase::Waiting {
                behind: *behind,
                at: at.clone(),
            }
        } else if !self.is_working() && !self.questions.is_empty() {
            Phase::NeedsAnswer
        } else {
            Phase::Running
        }
    }

    pub fn start_clock(&mut self) {
        self.since.get_or_insert_with(Instant::now);
    }

    pub fn stop_clock(&mut self) {
        if let Some(since) = self.since.take() {
            self.active += since.elapsed();
        }
    }

    pub fn active(&self) -> Duration {
        self.active + self.since.map_or(Duration::ZERO, |since| since.elapsed())
    }

    pub fn push(&mut self, work: Work) {
        if work.finds() {
            self.finding += 1;
            self.find.push(work);
        } else {
            match self.queue(&work) {
                Some(queue) => queue.push_back(work),
                None => self.small.push_back(work.folder(), work),
            }
        }
    }

    /// Like [`push`](Self::push), but it is the next one.
    fn push_first(&mut self, work: Work) {
        if work.finds() {
            return self.push(work); // `find` is a stack
        }
        match self.queue(&work) {
            Some(queue) => queue.push_front(work),
            None => self.small.push_front(work.folder(), work),
        }
    }

    /// Where work waits that finds nothing. `None` if it is small.
    fn queue(&mut self, work: &Work) -> Option<&mut VecDeque<Work>> {
        if work.is_large() {
            Some(&mut self.large)
        } else if work.is_rename() {
            Some(&mut self.renames)
        } else {
            None
        }
    }

    /// Lets the threads work in different folders, see [`turns`](crate::turns). Before there is any work.
    pub fn spread(&mut self) {
        self.small.spread(self.lanes.small);
    }

    /// The job adds files to a server. Together with [`spread`](Self::spread).
    pub fn limit_folders(&mut self) {
        self.small.limit(Lanes::ADD_TO_ONE_FOLDER);
    }

    pub fn push_later(&mut self, work: Work, delay: Duration) {
        if work.finds() {
            self.finding += 1;
        }
        self.next += 1;
        self.later.push(Reverse(Later {
            due: Instant::now() + delay,
            order: self.next,
            work,
        }));
    }

    /// Remembers that a place can't be reached, for whoever looks at the job until it can.
    pub fn lose(&mut self, at: Location, why: &Error, progress: Progress) {
        self.lost = Some((at, progress));
        self.lost_why = why.reason();
    }

    /// Whether what [`lost`](Self::lost) names is there, but shows a certificate that isn't trusted.
    pub fn is_untrusted(&self) -> bool {
        self.lost.is_some() && self.lost_why == Some(Reason::BadCertificate)
    }

    /// The place that can't be reached. When more was done since, it can.
    pub fn lost(&mut self, now: Progress) -> Option<Location> {
        self.lost.take_if(|(_, then)| {
            // Another file that failed takes its bytes back.
            then.bytes_done = then.bytes_done.min(now.bytes_done);
            now.bytes_done > then.bytes_done
                || now.items_done > then.items_done
                || now.items_total > then.items_total
        });
        self.lost.as_ref().map(|(at, _)| at.clone())
    }

    /// Notes that a file with the name of an item was found.
    pub fn compared(&mut self) {
        self.compared += 1;
        self.compared_at = Some(Instant::now());
    }

    /// How many names were found to be taken, while that is all that happens.
    pub fn comparing(&self) -> Option<u64> {
        let within = |at: Option<Instant>, time| at.is_some_and(|at| at.elapsed() < time);
        let compares = self.lists_names || within(self.compared_at, COMPARES);
        (compares && self.compared > 0 && !within(self.done_at, COPIES)).then_some(self.compared)
    }

    /// Remembers a server that this job works with.
    pub fn use_server(&mut self, at: &Location, backend: &Arc<dyn Backend>) {
        if at.scheme() != Scheme::S3 {
            return;
        }
        let is_known = |(known, by): &(Location, Arc<dyn Backend>)| {
            known.scheme() == at.scheme() && by.volume(known) == backend.volume(at)
        };
        if !self.servers.iter().any(is_known) {
            self.servers.push((at.clone(), backend.clone()));
        }
    }

    /// The first server that doesn't answer right now.
    pub fn out_of_reach(&self) -> Option<Location> {
        let mut servers = self.servers.iter();
        let silent = servers.find(|(_, backend)| backend.is_out_of_reach())?;
        Some(silent.0.clone())
    }

    pub fn set_closing(&mut self, questions: &[u64], closing: bool) {
        for open in &mut self.questions {
            if let Ask::Problem(problem) = &mut open.ask
                && questions.contains(&open.id)
            {
                problem.closing = closing;
            }
        }
    }

    pub fn set_holders(&mut self, question: u64, holders: Vec<Program>) {
        let open = self.questions.iter_mut().find(|open| open.id == question);
        if let Some(Ask::Problem(problem)) = open.map(|open| &mut open.ask) {
            problem.used_by = holders;
        }
    }

    pub fn ask(&mut self, ask: Ask, work: Work, stops: bool) {
        if stops {
            self.halted = true;
            // One question for everything that fails for the same reason.
            if let Some(open) = self.questions.iter_mut().find(|open| open.stops) {
                open.work.push(work);
                return;
            }
        }
        self.next += 1;
        self.questions.push(Open {
            id: self.next,
            ask,
            work: vec![work],
            stops,
            external: false,
        });
    }

    pub fn note(&mut self, problem: Problem) {
        self.problem_count += 1;
        if self.problems.len() < PROBLEMS {
            self.problems.push(problem);
        }
    }

    fn queued(&self) -> usize {
        self.small.len() + self.large.len() + self.renames.len()
    }

    fn can_rename(&self) -> bool {
        !self.renaming && !self.renames.is_empty()
    }

    /// Whether there may be something for a thread that waits.
    fn is_waiting(&self) -> bool {
        self.can_rename() || self.small.is_ready() || self.large.len() + self.find.len() > 0
    }

    /// The next piece of work for a thread, if there is one it may do.
    fn take(&mut self, role: Role) -> Option<Work> {
        if self.halted || (self.in_order && self.running > 0) {
            return None;
        }
        while self
            .later
            .peek()
            .is_some_and(|later| later.0.due <= Instant::now())
            && let Some(Reverse(later)) = self.later.pop()
        {
            if !later.work.finds() && self.small.is_full(later.work.folder()) {
                self.push_first(later.work);
                continue;
            }
            // Counted already. A second rename at the same time, now and then, does no harm.
            self.running_large += usize::from(later.work.is_large());
            self.renaming |= later.work.is_rename();
            return Some(later.work);
        }
        let one_lane = self.lanes.large == 0;
        let large_is_free = self.running_large < self.lanes.large.max(1);
        let find_first = role == Role::Lead && self.queued() < ENOUGH;
        if find_first && let Some(work) = self.find.pop() {
            return Some(work);
        }
        // A disk that has to seek gets one thread that reads or writes, beside the one that looks through folders.
        if role == Role::Lead && one_lane && self.small_threads > 0 {
            return self.find.pop();
        }
        if role != Role::Large
            && let Some(work) = self.small.take()
        {
            return Some(work);
        }
        if role != Role::Large
            && self.can_rename()
            && let Some(work) = self.renames.pop_front()
        {
            self.renaming = true;
            return Some(work);
        }
        if (role != Role::Small || one_lane)
            && large_is_free
            && let Some(work) = self.large.pop_front()
        {
            self.running_large += 1;
            return Some(work);
        }
        if role == Role::Large {
            return None;
        }
        self.find.pop()
    }

    /// Whether another thread would have something to do, and which.
    fn wanted(&mut self) -> Option<Role> {
        if self.idle > 0 || self.halted || self.in_order {
            return None;
        }
        let small = self.can_rename() || self.small.is_ready() || !self.find.is_empty();
        if small && self.small_threads < self.lanes.small {
            self.small_threads += 1;
            return Some(Role::Small);
        }
        if !self.large.is_empty() && self.large_threads < self.lanes.large {
            self.large_threads += 1;
            return Some(Role::Large);
        }
        None
    }

    /// Whether every thread has said where it is no longer busy.
    pub fn is_at_rest(&self) -> bool {
        self.running == 0 && self.small.is_at_rest()
    }

    fn nothing_left(&self) -> bool {
        self.halted || (self.find.is_empty() && self.queued() == 0 && self.later.is_empty())
    }

    /// Everything that will not be done any more.
    fn take_all(&mut self) -> Vec<Work> {
        let mut works: Vec<_> = std::mem::take(&mut self.find);
        works.extend(self.small.take_all());
        works.extend(self.large.drain(..));
        works.extend(self.renames.drain(..));
        works.extend(self.later.drain().map(|later| later.0.work));
        for question in self.questions.drain(..) {
            works.extend(question.work);
        }
        works.extend(self.stages.drain(..).flat_map(|stage| stage.works));
        self.halted = false;
        works
    }
}

enum Turn {
    Do(Work),
    /// The job was cancelled. These will not be done, but the folders they are in have to be written down.
    Drop(Vec<Work>),
    /// The last thread sees that everything is done.
    Finish,
    Leave,
}

impl Inner {
    /// Starts a thread. It was counted in [`State::threads`] before.
    pub fn spawn(self: &Arc<Self>, role: Role) {
        let job = self.clone();
        let name = format!("bex-fileop-{}", self.id.0);
        let started = thread::Builder::new()
            .name(name)
            .spawn(move || job.thread(role));
        if let Err(e) = started {
            log::error!("can't start a thread for a file operation: {e}");
            let mut state = self.state.lock();
            state.threads -= 1;
            if state.threads == 0 {
                // Nobody else is there. The next answer or cancel tries again.
                state.stop_clock();
            }
        }
    }

    /// What a thread does, from its first piece of work to its last.
    pub fn thread(self: Arc<Self>, role: Role) {
        loop {
            let work = match self.turn(role) {
                Turn::Do(work) => work,
                Turn::Drop(works) => {
                    works.into_iter().for_each(|work| self.drop_work(work));
                    continue;
                }
                Turn::Finish => return self.finish(),
                Turn::Leave => return,
            };
            let (large, finds, rename) = (work.is_large(), work.finds(), work.is_rename());
            // What finds something is in many folders, one after the other, and keeps nobody out of the first.
            let folder = (!finds).then(|| work.folder());
            if catch_unwind(AssertUnwindSafe(|| self.perform(work, role == Role::Lead))).is_err() {
                // The hook has logged the details. The item is lost to the counters, the others are not.
                log::error!("a step of a file operation panicked");
                self.ctl.cancel();
            }
            let mut state = self.state.lock();
            state.running -= 1;
            state.running_large -= usize::from(large);
            state.renaming &= !rename;
            if let Some(folder) = folder {
                state.small.end(folder);
            }
            state.finding -= usize::from(finds);
            if state.finding == 0 && state.stages.is_empty() {
                self.ctl.stats.finish_total();
            }
            // After a rename, this thread does the next one.
            if state.idle > 0 && (!rename || state.nothing_left()) {
                self.wake.notify_all();
            }
        }
    }

    fn turn(self: &Arc<Self>, role: Role) -> Turn {
        let mut state = self.state.lock();
        loop {
            if self.ctl.is_cancelled() {
                if state.running == 0 {
                    let works = state.take_all();
                    if !works.is_empty() {
                        return Turn::Drop(works);
                    }
                }
            } else if let Some(work) = state.take(role) {
                state.running += 1;
                if !work.finds() {
                    state.small.begin(work.folder());
                }
                // With one lane, whoever is hired would copy beside this thread.
                let copies_alone = state.lanes.large == 0 && role == Role::Lead && !work.finds();
                let hire = if copies_alone { None } else { state.wanted() };
                state.threads += usize::from(hire.is_some());
                let more = state.idle > 0 && state.is_waiting();
                drop(state);
                if let Some(role) = hire {
                    self.spawn(role);
                }
                if more {
                    self.wake.notify_one();
                }
                return Turn::Do(work);
            }
            let over = self.ctl.is_cancelled() || state.nothing_left();
            if over && state.running == 0 {
                if state.threads > 1 {
                    self.leave(&mut state, role);
                    self.wake.notify_all();
                    return Turn::Leave;
                }
                if !self.ctl.is_cancelled() {
                    if !state.questions.is_empty() {
                        self.leave(&mut state, role);
                        state.stop_clock();
                        drop(state);
                        // It can take hours until somebody answers.
                        self.there.lock().clear();
                        if let Some(engine) = self.engine.upgrade() {
                            engine.release(self);
                        }
                        self.changed();
                        return Turn::Leave;
                    }
                    if let Some(stage) = state.stages.pop_front() {
                        state.in_order = stage.in_order;
                        let works = stage.works.into_iter().rev();
                        works.for_each(|work| state.push_first(work));
                        continue;
                    }
                }
                return Turn::Finish;
            }
            state.idle += 1;
            match state.later.peek().map(|later| later.0.due) {
                Some(due) if !state.halted => {
                    self.wake.wait_until(&mut state, due);
                }
                _ => self.wake.wait(&mut state),
            }
            state.idle -= 1;
        }
    }

    fn leave(&self, state: &mut State, role: Role) {
        state.threads -= 1;
        match role {
            Role::Small => state.small_threads -= 1,
            Role::Large => state.large_threads -= 1,
            Role::Lead => {}
        }
    }

    /// Runs something that takes until the person has answered. If nobody else works meanwhile, the clock stands and
    /// others may have the disks.
    pub fn while_waiting<T>(self: &Arc<Self>, wait: impl FnOnce() -> T) -> T {
        self.waits(true);
        let answer = wait();
        self.waits(false);
        answer
    }

    fn waits(self: &Arc<Self>, begins: bool) {
        let engine = self.engine.upgrade();
        let is_working = {
            let mut state = self.state.lock();
            if begins {
                state.asking += 1;
            } else {
                state.asking -= 1;
            }
            let is_working = state.is_working();
            if !is_working {
                state.stop_clock();
            } else if !self.ctl.is_paused() {
                state.start_clock();
            }
            is_working
        };
        if let Some(engine) = engine {
            if !is_working {
                engine.release(self);
            } else if !begins {
                engine.hold(self);
            }
        }
        self.changed();
    }

    /// Waits for a server that was lost in the middle of a file, and opens what is left of the file with `open`.
    ///
    /// Nobody is asked: what has arrived would have to be fetched again after any answer but "wait". So it goes on until
    /// the server is back or the person cancels. Until then others may have the disks.
    pub fn reach_again<T>(
        self: &Arc<Self>,
        at: &Location,
        why: Error,
        open: impl Fn() -> Result<T>,
    ) -> Result<T> {
        log::info!("lost the connection to {at}, waiting for it: {why}");
        self.state.lock().lose(at.clone(), &why, self.progress());
        self.while_waiting(|| {
            let mut pauses = PAUSES.iter();
            loop {
                let next = pauses.next();
                let mut state = self.state.lock();
                // Nobody is there who could cancel.
                if next.is_none() && state.on_error == OnError::Skip {
                    return Err(why);
                }
                let until = Instant::now() + Duration::from_secs(*next.unwrap_or(&LAST_PAUSE));
                while Instant::now() < until && !self.ctl.is_cancelled() {
                    self.wake.wait_until(&mut state, until);
                }
                drop(state);
                self.ctl.checkpoint()?;
                match open() {
                    Err(e) if e.kind() == ErrorKind::Offline => {
                        log::debug!("still no connection to {at}: {e}");
                        // A server that is back can have another certificate.
                        self.state.lock().lose(at.clone(), &e, self.progress());
                    }
                    other => return other,
                }
            }
        })
    }

    /// Asks from a thread that can't go on without the answers, and waits for them.
    pub fn ask_and_wait(self: &Arc<Self>, asks: Vec<Ask>) -> Result<Vec<Answer>> {
        let ids: Vec<u64> = {
            let mut state = self.state.lock();
            let first = state.next + 1;
            for ask in asks {
                state.next += 1;
                let id = state.next;
                match standing_answer(&ask, state.on_conflict, state.on_error) {
                    Some(answer) => {
                        state.answers.insert(id, answer);
                    }
                    None => state.questions.push(Open {
                        id,
                        ask,
                        work: Vec::new(),
                        stops: false,
                        external: true,
                    }),
                }
            }
            (first..=state.next).collect()
        };
        let is_open = |state: &State| ids.iter().any(|id| !state.answers.contains_key(id));
        if is_open(&self.state.lock()) {
            self.while_waiting(|| {
                let mut state = self.state.lock();
                while is_open(&state) && !self.ctl.is_cancelled() {
                    self.wake.wait(&mut state);
                }
            });
        }
        self.ctl.cancel_flag().check()?;
        let mut state = self.state.lock();
        Ok(ids
            .iter()
            .filter_map(|id| state.answers.remove(id))
            .collect())
    }

    /// Adds what was found in a folder. Waits while the queue is full, if this thread is the one that should.
    pub fn found(self: &Arc<Self>, works: Vec<Work>, may_wait: bool) {
        let mut state = self.state.lock();
        works.into_iter().for_each(|work| state.push(work));
        // This thread may be busy with the folder for a while. The one that is hired hires the next.
        if let Some(role) = state.wanted() {
            state.threads += 1;
            drop(state);
            self.spawn(role);
            state = self.state.lock();
        }
        if state.idle > 0 {
            self.wake.notify_all();
        }
        // Other threads look through folders only when nothing else is left, so they never fill the queue for long.
        while may_wait
            && state.queued() > ENOUGH
            && state.threads > 1
            && !state.halted
            && !self.ctl.is_cancelled()
        {
            state.idle += 1;
            self.wake.wait_for(&mut state, Duration::from_millis(50));
            state.idle -= 1;
        }
    }

    /// The flag for calls that can only be cancelled.
    pub fn cancel_flag(&self) -> &Cancel {
        self.ctl.cancel_flag()
    }
}

/// What the person has said for all questions of a sort.
fn standing_answer(ask: &Ask, on_conflict: OnConflict, on_error: OnError) -> Option<Answer> {
    let answer = match ask {
        Ask::Conflict(_) => for_all(on_conflict)?,
        Ask::Problem(_) if on_error == OnError::Skip => Answer::Skip,
        _ => return None,
    };
    Some(decided(ask, answer, true))
}

/// The answer that a rule gives to every conflict.
pub(crate) fn for_all(rule: OnConflict) -> Option<Answer> {
    Some(match rule {
        OnConflict::Replace => Answer::Replace,
        OnConflict::ReplaceOlder => Answer::ReplaceOlder,
        OnConflict::KeepBoth => Answer::KeepBoth,
        OnConflict::Skip => Answer::Skip,
        OnConflict::Ask | OnConflict::Fail => return None,
    })
}

/// What an answer means for the two files that were shown.
pub(crate) fn decided(ask: &Ask, answer: Answer, for_all: bool) -> Answer {
    let Ask::Conflict(conflict) = ask else {
        return answer;
    };
    match answer {
        Answer::Replace | Answer::ReplaceOlder if for_all && conflict.from_this_job => {
            Answer::KeepBoth
        }
        Answer::ReplaceOlder if conflict.is_worth_replacing() => Answer::Replace,
        Answer::ReplaceOlder => Answer::Skip,
        answer => answer,
    }
}
