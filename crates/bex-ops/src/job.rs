//! One running operation, as the UI sees it.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Weak},
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    backend::VolumeKey,
    job::{JobCtl, Progress, Transit},
    location::Location,
    name::Name,
};
use bex_platform::{Owner, Program};
use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::{
    engine::{Shared, Tools},
    eta::Estimator,
    journal::{Content, Journal, Record},
    pool::{Open, State, Work, decided, for_all},
    request::{
        Answer, Ask, Direction, JobKind, OnConflict, OnError, Outcome, Question, QuestionId,
        Undoable,
    },
    there::There,
    work::{Act, Goal, Item, Naming, Placed},
};

/// Names a job. Never used twice by one engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(pub(crate) u64);

/// What a job is about, for its title. Doesn't change while it runs.
#[derive(Clone, Debug)]
pub struct About {
    /// What it does.
    pub kind: JobKind,
    /// Whether it was asked for, or takes back another job of that kind.
    pub direction: Direction,
    /// How many items were chosen. For undo, the number of steps, which is 0 until they were read.
    pub items: usize,
    /// The first of them.
    pub first: Option<Location>,
    /// The folder things go into, for copying and moving.
    pub to: Option<Location>,
}

/// Where a job is in its life.
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Another job works on the same disk. [`Job::start_now`] doesn't wait for it.
    Waiting {
        /// The job it waits for.
        behind: JobId,
        /// A place on that disk.
        at: Location,
    },
    /// Working. While [`Progress::total_is_final`] is false it also still counts.
    Running,
    /// Held by [`Job::pause`].
    Paused,
    /// Everything that could be done is done. The rest needs an answer: see [`Job::questions`].
    NeedsAnswer,
    /// Cancelled, but a call to Windows or a server has not come back yet.
    Stopping,
    /// Over. See [`Job::outcome`].
    Finished,
    /// Over, before everything was done. See [`Job::outcome`].
    Cancelled,
}

impl Phase {
    /// Whether nothing will change any more.
    pub fn is_over(&self) -> bool {
        matches!(self, Self::Finished | Self::Cancelled)
    }
}

/// A job at one moment.
#[derive(Clone, Debug)]
pub struct Status {
    /// Where it is in its life.
    pub phase: Phase,
    /// The counters. Items are files, links and folders. Items that are left out are not in `items_done`.
    pub progress: Progress,
    /// Items that were found but left out so far.
    pub skipped: u64,
    /// From 0 to 1, for the meter. By bytes and items together, so that it moves for many small files as well.
    /// `None` until all the work has been found.
    pub fraction: Option<f32>,
    /// Bytes per second during the last seconds. 0 for jobs that copy nothing.
    pub speed: u64,
    /// The time left. `None` until enough is known, which takes at least a second, and while nothing arrives.
    pub remaining: Option<Duration>,
    /// Something on the share or the server that can't be reached right now, while the job tries again by itself. After
    /// some attempts it asks: [`ProblemKind::ConnectionLost`](crate::ProblemKind::ConnectionLost). A file that has arrived
    /// in part is worth waiting for, and there it goes on trying.
    pub lost: Option<Location>,
    /// Whether that is because its certificate isn't trusted. Trusting it in a tab lets the job go on.
    pub untrusted: bool,
    /// While names are compared with those in the folder that things go into, and nothing else happens: how many files
    /// have a name that is taken there, so far. The question about them comes at the end.
    pub comparing: Option<u64>,
    /// How long it has worked, without pauses and waiting.
    pub active: Duration,
    /// Open questions.
    pub questions: usize,
    /// Items that could not be done so far.
    pub problems: usize,
}

/// A handle to a job. Clones are the same job.
///
/// **Every method returns at once** and can be called from the UI thread, but [`wait`](Self::wait). Nothing here is a
/// future or a stream: poll [`status`](Self::status) about ten times a second while the job is on screen, and let
/// [`Engine::on_change`](crate::Engine::on_change) tell when something else happens.
#[derive(Clone)]
pub struct Job(pub(crate) Arc<Inner>);

pub(crate) struct Inner {
    pub id: JobId,
    pub about: Mutex<About>,
    pub engine: Weak<Shared>,
    /// The same engine until the job is over: without it, nobody would write down what can be undone or start the next
    /// job. Whoever starts a job may drop the engine and keep only the job.
    pub keeps: Mutex<Option<Arc<Shared>>>,
    pub tools: Arc<Tools>,
    pub ctl: JobCtl,
    /// What S3 has fetched ahead or not sent yet.
    pub transit: Transit,
    pub state: Mutex<State>,
    /// Wakes the job's own threads.
    pub wake: Condvar,
    /// Wakes who waits for the end.
    pub over: Condvar,
    pub eta: Mutex<Estimator>,
    pub journal: Mutex<Option<Journal>>,
    /// The folders that may come back from the bin with what is known to be in them.
    pub had: Mutex<Vec<(Location, Content)>>,
    pub placed: Mutex<Placed>,
    /// What is known of the folders that things go into.
    pub there: There,
    /// The volumes of folders that files are moved out of and into, by [`Location::folder_key`].
    pub volumes: Mutex<HashMap<String, VolumeKey>>,
    /// Whether files in the folders that things are moved into can have more than one stream of data, in the same way.
    pub keeps_streams: Mutex<HashMap<String, bool>>,
    /// Whether two folders are one with two paths, in the same way: where from, and where to.
    pub same_folders: Mutex<HashMap<(String, String), bool>>,
    /// The job this one takes back.
    pub undoes: Mutex<Option<Record>>,
    /// The job that this one undoes or does again.
    pub takes_back: Option<JobId>,
}

/// An item that counts as much as this many bytes in [`Status::fraction`].
const ITEM: u64 = 64 << 10;

impl Job {
    /// Its number.
    pub fn id(&self) -> JobId {
        self.0.id
    }

    /// What it does with what.
    pub fn about(&self) -> About {
        self.0.about.lock().clone()
    }

    /// The job that this one undoes or does again.
    pub fn takes_back(&self) -> Option<JobId> {
        self.0.takes_back
    }

    /// Where it is right now.
    pub fn status(&self) -> Status {
        let job = &self.0;
        let progress = job.progress();
        let comparing;
        let (
            phase,
            lost,
            untrusted,
            silent,
            active,
            skipped,
            going,
            skipped_bytes,
            questions,
            problems,
        ) = {
            let mut state = job.state.lock();
            comparing = state.comparing();
            (
                state.public_phase(&job.ctl),
                state.lost(progress),
                state.is_untrusted(),
                state.out_of_reach(),
                state.active(),
                state.skipped,
                state.going.len() as u64,
                state.skipped_bytes,
                state.questions.len(),
                state.problem_count,
            )
        };
        let mut eta = job.eta.lock();
        // What was left out is not to be done any more, so it counts as done, without speeding anything up.
        let left = Progress {
            bytes_total: progress.bytes_total.saturating_sub(skipped_bytes),
            items_total: progress.items_total.saturating_sub(skipped + going),
            ..progress
        };
        // One of several connections can be lost while the others go on.
        let lost = lost
            .or_else(|| silent.filter(|_| eta.is_silent()))
            .filter(|_| phase == Phase::Running);
        let is_moving = phase == Phase::Running && lost.is_none();
        if is_moving {
            eta.sample(Instant::now(), left);
        } else {
            eta.interrupt();
        }
        let weight = |bytes: u64, items: u64| bytes as f64 + items as f64 * ITEM as f64;
        let fraction = match phase {
            Phase::Finished => Some(1.0),
            _ if progress.total_is_final => {
                let total = weight(left.bytes_total, left.items_total);
                let done = weight(left.bytes_done, left.items_done);
                Some(if total > 0.0 {
                    (done / total).min(1.0) as f32
                } else if progress.items_total > 0 {
                    1.0 // the rest was skipped
                } else {
                    0.0 // not even the first item could be looked at yet
                })
            }
            _ => None,
        };
        let speed = if is_moving { eta.bytes_per_second() } else { 0 };
        Status {
            remaining: is_moving.then(|| eta.remaining()).flatten(),
            speed,
            comparing: comparing.filter(|_| is_moving && speed == 0),
            phase,
            untrusted: untrusted && lost.is_some(),
            lost,
            progress,
            skipped,
            fraction,
            active,
            questions,
            problems,
        }
    }

    /// What the person has to decide, the oldest first.
    pub fn questions(&self) -> Vec<Question> {
        let state = self.0.state.lock();
        state.questions.iter().map(|open| open.public()).collect()
    }

    /// The latest of the open questions. Their numbers grow, so a higher one than before means that there is a new
    /// question, also when another one was answered meanwhile.
    pub fn latest_question(&self) -> Option<QuestionId> {
        let state = self.0.state.lock();
        state.questions.iter().map(|open| QuestionId(open.id)).max()
    }

    /// Answers one question. False if it isn't open any more, or if the answer doesn't fit it.
    pub fn answer(&self, id: QuestionId, answer: Answer) -> bool {
        self.answer_many([(id, answer)]) == 1
    }

    /// Answers several questions at once and returns how many answers were taken. With several
    /// [`Answer::AsAdministrator`], Windows asks once for all of them.
    pub fn answer_many(&self, answers: impl IntoIterator<Item = (QuestionId, Answer)>) -> usize {
        let answers: HashMap<_, _> = answers.into_iter().collect();
        self.answer_each(self.0.state.lock(), |open| {
            Some((answers.get(&QuestionId(open.id))?.clone(), false))
        })
    }

    /// Answers the conflicts of a table that somebody has looked at, and sets the rule for those that weren't in it: they
    /// came up while it was open, or are still to come. A conflict that is asked about once more, because the file there
    /// is another one by now, is never answered by the rule: it stays open until it was in a table as well.
    pub fn answer_table(
        &self,
        answers: impl IntoIterator<Item = (QuestionId, Answer)>,
        rule: OnConflict,
    ) {
        let answers: HashMap<_, _> = answers.into_iter().collect();
        let mut state = self.0.state.lock();
        state.on_conflict = rule;
        // In one go. With the state let go in between, a file that has changed could be asked about and answered before
        // anybody has seen the question.
        self.answer_each(state, |open| {
            if let Some(answer) = answers.get(&QuestionId(open.id)) {
                return Some((answer.clone(), false));
            }
            let is_new = matches!(open.ask, Ask::Conflict(_)) && !open.is_again();
            for_all(rule).filter(|_| is_new).map(|rule| (rule, true))
        });
    }

    /// `answer` gives the answer to a question, and whether it is one for all of them.
    fn answer_each(
        &self,
        mut state: MutexGuard<'_, State>,
        answer: impl Fn(&Open) -> Option<(Answer, bool)>,
    ) -> usize {
        let mut elevated: Option<(Vec<Work>, Owner)> = None;
        let mut taken = 0;
        // Once through all of them: a folder of ten thousand names that are taken is answered on the UI thread.
        for open in std::mem::take(&mut state.questions) {
            let answer = answer(&open);
            let Some((answer, for_all)) =
                answer.filter(|(answer, _)| fits(&open.ask, answer, open.external))
            else {
                state.questions.push(open);
                continue;
            };
            taken += 1;
            let answer = decided(&open.ask, answer, for_all);
            if open.stops {
                state.halted = false;
            }
            if open.external {
                state.answers.insert(open.id, answer);
                continue;
            }
            for work in open.work {
                match &answer {
                    Answer::AsAdministrator(owner) => {
                        let elevated = elevated.get_or_insert_with(|| (Vec::new(), *owner));
                        elevated.0.push(work);
                    }
                    answer => state.push(apply(work, answer)),
                }
            }
        }
        if let Some((works, owner)) = elevated {
            state.push(Work::Elevated(works, owner));
        }
        if taken > 0 {
            self.go_on(state);
        }
        taken
    }

    /// Answers every open conflict and all that will still come: "Apply to all". [`OnConflict::Ask`] and
    /// [`OnConflict::Fail`] only change what happens from now on. Whoever shows the conflicts one by one uses
    /// [`answer_table`](Self::answer_table).
    ///
    /// A file that has changed since its question came is asked about again, whatever the rule says.
    ///
    /// Where both files are from this job ([`Conflict::from_this_job`](crate::Conflict::from_this_job)), "replace" keeps
    /// both.
    pub fn answer_conflicts(&self, rule: OnConflict) {
        let mut state = self.0.state.lock();
        state.on_conflict = rule;
        if let Some(answer) = for_all(rule) {
            self.answer_all(state, answer, |ask| matches!(ask, Ask::Conflict(_)));
        }
    }

    /// Skips every open problem and all that will still come: "Skip all".
    pub fn skip_problems(&self) {
        let mut state = self.0.state.lock();
        state.on_error = OnError::Skip;
        self.answer_all(state, Answer::Skip, |ask| matches!(ask, Ask::Problem(_)));
    }

    /// Tries everything again that has a problem.
    pub fn retry_problems(&self) {
        let state = self.0.state.lock();
        self.answer_all(state, Answer::TryAgain, |ask| {
            matches!(ask, Ask::Problem(_))
        });
    }

    /// Asks the programs that hold the item of a question to close, and waits for them on a thread of its own. When they
    /// have let go, that question and all others about the same programs are answered with `TryAgain`. When they haven't
    /// after a while, the questions are as before. Meanwhile [`Problem::closing`](crate::Problem::closing) is set, and any
    /// answer still counts.
    pub fn close_programs(&self, id: QuestionId) {
        let mut asked: Vec<Program> = Vec::new();
        let mut waiting = Vec::new();
        {
            let mut state = self.0.state.lock();
            let problems = || {
                state.questions.iter().filter_map(|open| match &open.ask {
                    Ask::Problem(problem) if problem.can_close() && !problem.closing => {
                        Some((open.id, problem))
                    }
                    _ => None,
                })
            };
            let Some((_, chosen)) = problems().find(|(open, _)| *open == id.0) else {
                return;
            };
            let programs: Vec<u32> = chosen.used_by.iter().map(|program| program.id).collect();
            for (open, problem) in problems() {
                if problem.used_by.iter().all(|p| programs.contains(&p.id)) {
                    asked.extend(problem.used_by.iter().cloned());
                    waiting.push(open);
                }
            }
            state.set_closing(&waiting, true);
        }
        self.0.changed();
        let (job, questions) = (self.clone(), waiting.clone());
        let wait = move || {
            let fast = &job.0.tools.fast;
            let is_open = || {
                let state = job.0.state.lock();
                let waits = |open: &Open| questions.contains(&open.id);
                !state.is_over() && state.questions.iter().any(waits)
            };
            let closed = fast.close_programs(&asked, &is_open);
            let mut free = Vec::new();
            for question in job.questions() {
                let Ask::Problem(problem) = &question.ask else {
                    continue;
                };
                if !questions.contains(&question.id.0) {
                    continue;
                }
                // One of several can have closed.
                if closed || !problem.used_by.iter().any(|p| fast.still_uses(p)) {
                    free.push((question.id, Answer::TryAgain));
                    continue;
                }
                // It can have closed its window and gone on without one. Then there is nothing left to ask.
                let holders = job.0.holders(problem);
                job.0.state.lock().set_holders(question.id.0, holders);
            }
            job.answer_many(free);
            job.0.state.lock().set_closing(&questions, false);
            job.0.changed();
        };
        let started = thread::Builder::new().name("bex-close".into()).spawn(wait);
        if let Err(e) = started {
            log::error!("can't start a thread to wait for a program: {e}");
            self.0.state.lock().set_closing(&waiting, false);
            self.0.changed();
        }
    }

    fn answer_all(
        &self,
        state: MutexGuard<'_, State>,
        answer: Answer,
        which: impl Fn(&Ask) -> bool,
    ) {
        self.answer_each(state, |open| {
            which(&open.ask).then(|| (answer.clone(), true))
        });
    }

    /// Holds the job. Copies stop within a file. Other jobs on the same disk can go on meanwhile.
    pub fn pause(&self) {
        self.0.state.lock().stop_clock();
        self.0.ctl.set_paused(true);
        if let Some(engine) = self.0.engine.upgrade() {
            engine.release(&self.0);
        }
        self.0.changed();
    }

    /// Goes on. Doesn't wait for other jobs on the same disk, which may have started since.
    pub fn resume(&self) {
        let waiting = {
            let mut state = self.0.state.lock();
            self.0.ctl.set_paused(false);
            if state.is_working() {
                state.start_clock();
            }
            state.waiting.is_some()
        };
        if let Some(engine) = self.0.engine.upgrade() {
            if waiting {
                engine.grant();
            } else {
                engine.hold(&self.0);
            }
        }
        self.0.changed();
    }

    /// Stops the job, whatever it is doing. What was done stays, and half a file is removed.
    pub fn cancel(&self) {
        self.0.ctl.cancel();
        let state = self.0.state.lock();
        // Under the lock: a thread that has looked before the cancel is waiting by now, and hears this.
        self.0.wake.notify_all();
        if state.threads == 0 && !state.is_over() {
            self.go_on(state); // somebody has to write down how it ended
        } else {
            drop(state);
            self.0.changed();
        }
    }

    /// Doesn't wait for the other jobs on the same disk any longer.
    pub fn start_now(&self) {
        if let Some(engine) = self.0.engine.upgrade() {
            engine.start_now(&self.0);
        }
    }

    /// How it ended. `None` until it has.
    pub fn outcome(&self) -> Option<Outcome> {
        self.0.state.lock().outcome.clone()
    }

    /// Whether it can be undone now. False again after it was, and when fifty other jobs came after it.
    pub fn can_undo(&self) -> bool {
        let done = self.0.state.lock().outcome.as_ref().map(|o| o.undo);
        done.is_some_and(|undo| undo != Undoable::No)
            && self
                .0
                .engine
                .upgrade()
                .is_some_and(|engine| engine.has_record(self.0.id))
    }

    /// Blocks until the job is over. **For tests and command lines only.** A job that needs an answer is not over.
    pub fn wait(&self) -> Outcome {
        let mut state = self.0.state.lock();
        loop {
            if let Some(outcome) = &state.outcome {
                return outcome.clone();
            }
            self.0.over.wait(&mut state);
        }
    }

    /// Blocks until the job is over or needs an answer, or until the time has passed. For tests and command lines.
    pub fn wait_for(&self, time: Duration) -> Phase {
        let until = Instant::now() + time;
        let mut state = self.0.state.lock();
        loop {
            let phase = state.public_phase(&self.0.ctl);
            if phase.is_over() || phase == Phase::NeedsAnswer {
                return phase;
            }
            if self.0.over.wait_until(&mut state, until).timed_out() {
                return state.public_phase(&self.0.ctl);
            }
        }
    }

    /// Makes sure somebody works on what was just added.
    fn go_on(&self, mut state: MutexGuard<'_, State>) {
        let start = state.threads == 0 && state.waiting.is_none() && !state.is_over();
        let cancelled = self.0.ctl.is_cancelled() && state.threads == 0 && !state.is_over();
        if start || cancelled {
            state.waiting = None;
            state.threads = 1;
            if !self.0.ctl.is_paused() {
                state.start_clock();
            }
        }
        drop(state);
        self.0.wake.notify_all();
        if start || cancelled {
            if let Some(engine) = self.0.engine.upgrade() {
                engine.hold(&self.0);
            }
            self.0.spawn(crate::pool::Role::Lead);
        }
        self.0.changed();
    }
}

impl fmt::Debug for Job {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Job({}, {:?})", self.0.id.0, self.0.about.lock().kind)
    }
}

impl Inner {
    /// How far it is, for whoever looks.
    pub fn progress(&self) -> Progress {
        let read = self.ctl.stats.read();
        let done = read.bytes_done.saturating_add_signed(self.transit.get());
        Progress {
            bytes_done: done.min(read.bytes_total.max(read.bytes_done)),
            ..read
        }
    }

    /// Tells whoever listens that something other than the counters has changed.
    pub fn changed(self: &Arc<Self>) {
        self.over.notify_all();
        if let Some(engine) = self.engine.upgrade() {
            engine.tell(&Job(self.clone()));
        }
    }
}

fn fits(ask: &Ask, answer: &Answer, external: bool) -> bool {
    use crate::request::ProblemKind as P;
    match (ask, answer) {
        (_, Answer::Skip) => true,
        (Ask::Password { .. }, answer) => matches!(answer, Answer::Password(_)),
        (Ask::Large { .. }, answer) => *answer == Answer::GoOn,
        (Ask::Conflict(_), Answer::Replace | Answer::ReplaceOlder | Answer::KeepBoth) => true,
        (Ask::Problem(_), Answer::TryAgain) => true,
        // The other answers need the engine to know the item.
        _ if external => false,
        (Ask::Conflict(_), answer) => matches!(answer, Answer::Rename(_) | Answer::TryAgain),
        (Ask::Problem(problem), answer) => match answer {
            Answer::Rename(_) => matches!(problem.kind, P::BadName | P::FolderAndFile | P::Other),
            Answer::KeepBoth => matches!(problem.kind, P::FolderAndFile | P::MayNotReplace),
            Answer::ChangeAnyway => problem.kind == P::ReadOnly,
            Answer::GoOn => problem.kind == P::LosesData,
            Answer::DeletePermanently => problem.kind == P::NoRecycleBin,
            Answer::AsAdministrator(_) => problem.can_elevate,
            _ => false,
        },
    }
}

/// Changes a parked piece of work so that doing it again does what was answered. No I/O: this is the UI thread.
fn apply(work: Work, answer: &Answer) -> Work {
    let mut item = match (work, answer) {
        (work, Answer::Skip) => return Work::Skip(Box::new(work)),
        (Work::Item(item), _) => item,
        (Work::Batch(mut items), Answer::DeletePermanently) if items.len() == 1 => {
            Box::new(items.remove(0))
        }
        (work, _) => return work.fresh(),
    };
    let item_ref: &mut Item = &mut item;
    item_ref.tries = 0;
    match answer {
        Answer::Replace => item_ref.replace = true,
        Answer::KeepBoth => {
            item_ref.replace = false;
            item_ref.naming = Naming::Number(1);
            item_ref.rename_target();
        }
        Answer::Rename(name) => {
            item_ref.naming = Naming::AsIs;
            item_ref.wanted = name.clone() as Name;
            item_ref.rename_target();
        }
        Answer::ChangeAnyway => item_ref.force = true,
        Answer::GoOn => item_ref.loses_data = true,
        Answer::DeletePermanently => {
            item_ref.goal = Goal::Delete;
            item_ref.act = Act::Start;
        }
        // "Replace older" has become one of the others by now, see `decided`.
        Answer::Skip
        | Answer::TryAgain
        | Answer::ReplaceOlder
        | Answer::Password(_)
        | Answer::AsAdministrator(_) => {}
    }
    Work::Item(item)
}
