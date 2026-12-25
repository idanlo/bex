//! All operations of the program: what runs, what waits, what can be undone.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Once,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};

use bex_core::{
    backend::{Backends, Caps, VolumeKey},
    entry::Entry,
    error::{Error, Result},
    job::{JobCtl, Transit},
    location::Location,
    path::LocalPath,
};
use bex_platform::{FastOps, RecycleBin, Services};
use parking_lot::{Condvar, Mutex};

use crate::{
    job::{About, Inner, Job, JobId, Phase},
    journal::{Facts, History, Journal, Key, Record, Step, Take},
    pool::{Lanes, Role, Stage, State, Work},
    request::{
        Answer, Ask, Direction, JobKind, OnConflict, OnError, Outcome, Problem, Request, Source,
        What,
    },
    work::{Act, Goal, How, Item},
};

/// Copies that are smaller than this don't wait for others on the same disk.
const SMALL_JOB: (usize, u64) = (1000, 64 << 20);
/// Finished jobs that are kept if nobody dismisses them.
const FINISHED: usize = 200;
/// How many items a server deletes in one request (S3).
const DELETE_AT_ONCE: usize = 1000;

/// What the engine works with.
#[derive(Clone)]
pub struct Setup {
    /// Where things are read, written and listed.
    pub backends: Backends,
    /// What Windows does faster for files on disks and shares.
    pub fast_ops: Arc<dyn FastOps>,
    /// The Recycle Bin.
    pub recycle_bin: Arc<dyn RecycleBin>,
    /// The folder for journals, nobody else's. Without one they stay in memory.
    pub journal: Option<PathBuf>,
    /// Leave the journals of an earlier run alone, for [`Engine::load_history`]. Otherwise they are removed with the
    /// first job, because undo ends when Bex closes.
    pub keep_history: bool,
    /// Instead of what suits the disk. For measuring.
    pub lanes: Option<Lanes>,
    /// How long it takes the person to read that a step can't be undone. Until then, another undo doesn't count: it
    /// would take back the step before, and nobody would have seen why.
    pub reading: Duration,
}

/// See [`Setup::reading`]. Somebody who presses Ctrl+Z twice, or holds it down, is faster.
const READING: Duration = Duration::from_secs(1);

impl Setup {
    /// The usual setup: the services of this system, and journals in this folder.
    pub fn new(backends: Backends, services: &Services, journal: Option<PathBuf>) -> Self {
        Self {
            backends,
            fast_ops: services.fast_ops.clone(),
            recycle_bin: services.recycle_bin.clone(),
            journal,
            keep_history: false,
            lanes: None,
            reading: READING,
        }
    }
}

pub(crate) struct Tools {
    pub backends: Backends,
    pub fast: Arc<dyn FastOps>,
    pub bin: Arc<dyn RecycleBin>,
}

type Listener = Arc<dyn Fn(&Job) + Send + Sync>;

pub(crate) struct Shared {
    tools: Arc<Tools>,
    journal: Option<PathBuf>,
    keep_history: bool,
    lanes: Option<Lanes>,
    reading: Duration,
    cleaned: Once,
    next: AtomicU64,
    /// The oldest first.
    jobs: Mutex<Vec<Job>>,
    queue: Mutex<Queue>,
    history: Mutex<History>,
    listeners: Mutex<Vec<Listener>>,
}

/// Which jobs copy on which disks. Two on one hard disk take far longer than one after the other.
#[derive(Default)]
struct Queue {
    working: Vec<Working>,
    waiting: VecDeque<Waiting>,
}

struct Working {
    job: JobId,
    volumes: Vec<(VolumeKey, Location)>,
    /// False while it is paused or needs an answer: others can go on.
    active: bool,
}

struct Waiting {
    job: Arc<Inner>,
    volumes: Vec<(VolumeKey, Location)>,
}

/// Runs file operations. One for the whole program: clones are the same engine.
///
/// ```no_run
/// # use bex_core::{backend::Backends, location::Location};
/// # use bex_ops::{Engine, Request, Setup};
/// # let (backends, services) = (Backends::new(), bex_platform::Services::fallback());
/// let engine = Engine::new(Setup::new(backends, &services, None));
/// let job = engine.start(Request::copy(
///     [Location::parse(r"C:\photos").unwrap()],
///     Location::parse(r"D:\").unwrap(),
/// ));
/// println!("{:?}", job.status().fraction);
/// ```
#[derive(Clone)]
pub struct Engine(Arc<Shared>);

/// Something that can be undone or redone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Undo {
    /// What it was, for "Undo move".
    pub kind: JobKind,
    /// Which job. For one that was undone and redone, the latest.
    pub job: JobId,
}

/// All jobs that are not over, taken together: for the status bar and the taskbar button.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Overview {
    /// Jobs that are not over.
    pub jobs: usize,
    /// Those of them that need an answer now, or have an open question while they go on.
    pub asking: usize,
    /// Those that are paused.
    pub paused: usize,
    /// Items that could not be done, in these jobs and in finished ones that were not dismissed.
    pub problems: usize,
    /// From 0 to 1. `None` while a job still counts, and when there is none.
    pub fraction: Option<f32>,
}

impl Engine {
    /// An engine that does nothing yet. It has no threads until something is started.
    pub fn new(setup: Setup) -> Self {
        Self(Arc::new(Shared {
            tools: Arc::new(Tools {
                backends: setup.backends,
                fast: setup.fast_ops,
                bin: setup.recycle_bin,
            }),
            journal: setup.journal,
            keep_history: setup.keep_history,
            lanes: setup.lanes,
            reading: setup.reading,
            cleaned: Once::new(),
            next: AtomicU64::new(1),
            jobs: Mutex::default(),
            queue: Mutex::default(),
            history: Mutex::default(),
            listeners: Mutex::default(),
        }))
    }

    /// Starts an operation, or lines it up behind another on the same disk. Returns at once.
    pub fn start(&self, request: Request) -> Job {
        let to = match &request.what {
            What::Copy(_, to) | What::Move(_, to) => Some(to.clone()),
            _ => None,
        };
        let (kind, items, first) = match &request.what {
            What::Copy(items, _) => (JobKind::Copy, items.len(), items.first().map(at)),
            What::Move(items, _) => (JobKind::Move, items.len(), items.first().map(at)),
            What::Recycle(items) => (JobKind::Recycle, items.len(), items.first().map(at)),
            What::Delete(items) => (JobKind::Delete, items.len(), items.first().map(at)),
            What::Rename(items) => {
                let first = items.first().map(|(item, _)| at(item));
                (JobKind::Rename, items.len(), first)
            }
            What::NewFolder(inside, name) => {
                (JobKind::NewFolder, 1, inside.child(name, kind_of(true)))
            }
            What::NewFile(inside, name) => {
                (JobKind::NewFile, 1, inside.child(name, kind_of(false)))
            }
        };
        let about = About {
            kind,
            direction: Direction::Forward,
            items,
            first,
            to,
        };
        let state = State::new(request.on_conflict, request.on_error, items);
        let (what, now) = (request.what, request.now);
        self.0.launch(about, state, None, move |job| {
            let plan = job.prepare(what);
            (plan, now)
        })
    }

    /// Runs work of another engine as a job in this list, with the same progress, pause, cancel and undo. For
    /// extracting and compressing, which `bex-archive` does.
    ///
    /// `run` gets a thread of its own. It counts in [`External::ctl`], calls `checkpoint` there, and reports what it made
    /// with [`External::made`].
    pub fn run(
        &self,
        kind: JobKind,
        items: Vec<Location>,
        to: Option<Location>,
        run: impl FnOnce(&External) -> Result<()> + Send + 'static,
    ) -> Job {
        let about = About {
            kind,
            direction: Direction::Forward,
            items: items.len(),
            first: items.first().cloned(),
            to: to.clone(),
        };
        let state = State::new(OnConflict::Ask, OnError::Ask, 0);
        self.0.launch(about, state, None, move |_| {
            let mut plan = Plan::default();
            plan.folders.extend(to);
            plan.stages = vec![Stage {
                works: vec![Work::External(Box::new(run))],
                in_order: false,
            }];
            (plan, true)
        })
    }

    /// All jobs that were not dismissed, the newest first.
    pub fn jobs(&self) -> Vec<Job> {
        self.0.jobs.lock().iter().rev().cloned().collect()
    }

    /// The job with this number, if it was not dismissed.
    pub fn job(&self, id: JobId) -> Option<Job> {
        self.0
            .jobs
            .lock()
            .iter()
            .find(|job| job.id() == id)
            .cloned()
    }

    /// Takes a finished job off the list. It can still be undone.
    pub fn dismiss(&self, id: JobId) {
        let mut jobs = self.0.jobs.lock();
        jobs.retain(|job| job.id() != id || job.outcome().is_none());
    }

    /// Everything together, for the status bar.
    pub fn overview(&self) -> Overview {
        let mut overview = Overview::default();
        let (mut done, mut all, mut known) = (0.0, 0.0, true);
        for job in self.jobs() {
            let status = job.status();
            overview.problems += status.problems;
            if status.phase.is_over() {
                continue;
            }
            overview.jobs += 1;
            overview.asking += usize::from(status.questions > 0);
            overview.paused += usize::from(status.phase == Phase::Paused);
            let weight = status.progress.bytes_total as f64
                + status.progress.items_total as f64 * 65536.0
                + 1.0;
            match status.fraction {
                Some(fraction) => done += fraction as f64 * weight,
                None => known = false,
            }
            all += weight;
        }
        overview.fraction = (known && all > 0.0).then(|| (done / all) as f32);
        overview
    }

    /// Pauses or resumes every job that is not over.
    pub fn pause_all(&self, pause: bool) {
        for job in self.jobs().iter().filter(|job| job.outcome().is_none()) {
            if pause { job.pause() } else { job.resume() }
        }
    }

    /// Cancels every job that is not over.
    pub fn cancel_all(&self) {
        let jobs = self.jobs();
        jobs.iter()
            .filter(|job| job.outcome().is_none())
            .for_each(Job::cancel);
    }

    /// Calls `listener` when a job starts, ends, waits, asks, or gets an answer. Not for progress: poll that.
    ///
    /// It is called on the threads of the jobs and on whatever thread changes one, without any lock held. It must be
    /// quick: usually it only wakes the UI.
    pub fn on_change(&self, listener: impl Fn(&Job) + Send + Sync + 'static) {
        self.0.listeners.lock().push(Arc::new(listener));
    }

    /// What Ctrl+Z is about: the last thing that was done, also when it can't be undone or still runs.
    pub fn next_undo(&self) -> Option<Undo> {
        let running = self.0.running();
        let history = self.0.history.lock();
        match history.not_finished(running) {
            Some((job, kind)) => Some(Undo { kind, job }),
            None => history.undo.last().map(Record::public),
        }
    }

    /// What Ctrl+Y would redo.
    pub fn next_redo(&self) -> Option<Undo> {
        self.0.history.lock().redo.last().map(Record::public)
    }

    /// Undoes the latest job. If something has changed since, nothing is undone and the job ends with a
    /// [`ProblemKind::Changed`](crate::ProblemKind::Changed). If it can't be undone right now, for example because a
    /// server is away, the job ends with that problem and can be undone later. `None` if there is nothing to undo.
    ///
    /// **Never past the last thing that was done.** When that can't be undone at all, or still runs, the job does nothing
    /// and ends with [`Outcome::no_undo`]. Only the next undo is about the step before, and not one that comes within
    /// [`Setup::reading`]: that gives `None`.
    ///
    /// **One after the other.** While another undo or redo runs, this gives `None` too: it is remembered and starts by
    /// itself when that one has worked, and [`on_change`](Self::on_change) tells. The second Ctrl+Z needs the files where
    /// the first one puts them. When the first one fails or is cancelled, the ones after it are forgotten.
    pub fn undo(&self) -> Option<Job> {
        self.0.take(Take::Undo)
    }

    /// Does the job again that was undone last. Waits its turn like [`undo`](Self::undo).
    pub fn redo(&self) -> Option<Job> {
        self.0.take(Take::Redo)
    }

    /// Undoes a certain job, also if others came after it. `None` if it can't be undone any more. Waits its turn like
    /// [`undo`](Self::undo).
    pub fn undo_job(&self, id: JobId) -> Option<Job> {
        self.0.take(Take::Job(id))
    }

    /// Reads the journals of an earlier run. **Blocks.** For command lines, where every command is a run of its own.
    pub fn load_history(&self) {
        if let Some(folder) = &self.0.journal {
            *self.0.history.lock() = History::load(folder);
        }
    }

    /// Blocks until no job runs any more or `time` has passed. Jobs that need an answer don't count as running. True if
    /// nothing runs. For closing Bex, on a thread that may wait.
    pub fn wait_idle(&self, time: Duration) -> bool {
        let until = std::time::Instant::now() + time;
        loop {
            let jobs = self.jobs();
            let idle = jobs.iter().all(|job| {
                let left = until.saturating_duration_since(std::time::Instant::now());
                let phase = job.wait_for(left);
                phase.is_over() || phase == Phase::NeedsAnswer
            });
            // An undo that waited for another one has started meanwhile.
            let last = |jobs: &[Job]| jobs.first().map(Job::id);
            if !idle || last(&self.jobs()) == last(&jobs) {
                return idle;
            }
        }
    }
}

fn at(source: &Source) -> Location {
    source.at.clone()
}

fn kind_of(folder: bool) -> bex_core::entry::Kind {
    use bex_core::entry::Kind;
    if folder { Kind::Folder } else { Kind::File }
}

/// What a request comes down to.
#[derive(Default)]
struct Plan {
    stages: Vec<Stage>,
    /// The disks to line up for. Empty if nothing is copied.
    volumes: Vec<(VolumeKey, Location)>,
    lanes: Option<Lanes>,
    /// Files are made on a network drive.
    adds_to_share: bool,
    folders: Vec<Location>,
}

impl Shared {
    fn launch(
        self: &Arc<Self>,
        about: About,
        state: State,
        undoes: Option<Record>,
        plan: impl FnOnce(&Arc<Inner>) -> (Plan, bool) + Send + 'static,
    ) -> Job {
        let job = Job(Arc::new(Inner {
            id: JobId(self.next.fetch_add(1, Relaxed)),
            about: Mutex::new(about),
            engine: Arc::downgrade(self),
            keeps: Mutex::new(Some(self.clone())),
            tools: self.tools.clone(),
            ctl: JobCtl::new(),
            transit: Transit::default(),
            state: Mutex::new(state),
            wake: Condvar::new(),
            over: Condvar::new(),
            eta: Mutex::default(),
            journal: Mutex::new(None),
            had: Mutex::default(),
            placed: Mutex::default(),
            there: Mutex::default(),
            volumes: Mutex::default(),
            keeps_streams: Mutex::default(),
            same_folders: Mutex::default(),
            takes_back: undoes.as_ref().map(|record| record.job),
            undoes: Mutex::new(undoes),
        }));
        {
            let mut jobs = self.jobs.lock();
            jobs.push(job.clone());
            let finished = jobs.iter().filter(|job| job.outcome().is_some()).count();
            if finished > FINISHED
                && let Some(oldest) = jobs.iter().position(|job| job.outcome().is_some())
            {
                jobs.remove(oldest);
            }
        }
        let (inner, engine) = (job.0.clone(), self.clone());
        let begin = move || {
            engine.clean();
            let kind = inner.about.lock().kind;
            *inner.journal.lock() = Some(Journal::new(engine.journal.as_deref(), kind));
            let (plan, now) = plan(&inner);
            {
                let mut state = inner.state.lock();
                state.stages.extend(plan.stages);
                state.lanes = engine.lanes.or(plan.lanes).unwrap_or(Lanes::SSD);
                if plan.lanes == Some(Lanes::SHARE) {
                    state.spread();
                    if plan.adds_to_share {
                        state.limit_folders();
                    }
                }
                state.folders = plan.folders;
            }
            if engine.enter(&inner, plan.volumes, now) {
                drop(engine);
                inner.thread(Role::Lead);
            }
        };
        let name = format!("bex-fileop-{}", job.0.id.0);
        if let Err(e) = thread::Builder::new().name(name).spawn(begin) {
            log::error!("can't start a file operation: {e}");
            if let Some(record) = job.0.undoes.lock().take() {
                let is_undo = job.0.about.lock().direction == Direction::Undo;
                let mut history = self.history.lock();
                history.is_over(false, false);
                let old = history.add(record, is_undo);
                drop(history);
                if let Some(old) = old {
                    old.remove();
                }
            }
            let problem = Problem::new(crate::ProblemKind::Other, Location::Home, e.into());
            job.0.keeps.lock().take();
            let mut state = job.0.state.lock();
            state.threads = 0;
            state.outcome = Some(Outcome {
                cancelled: true,
                problems: vec![problem],
                problem_count: 1,
                ..Outcome::default()
            });
        }
        self.tell(&job);
        job
    }

    /// Once, before the first journal is written.
    fn clean(&self) {
        self.cleaned.call_once(|| {
            if let Some(folder) = self.journal.as_ref().filter(|_| !self.keep_history) {
                History::forget(folder);
            }
        });
    }

    /// Undoes or redoes something, or remembers to do it after what is being undone now.
    fn take(self: &Arc<Self>, what: Take) -> Option<Job> {
        let running = self.running();
        let (record, direction) = {
            let mut history = self.history.lock();
            if history.busy {
                history.next.push_back(what);
                return None;
            }
            // Whoever names a job has seen which one it is.
            if !matches!(what, Take::Job(_)) && history.is_being_told(self.reading) {
                return None;
            }
            let found = history.take(what, running)?;
            history.busy = true;
            found
        };
        Some(self.take_back(record, direction))
    }

    /// The latest job that isn't over, but for those that take back another one.
    fn running(&self) -> Option<(JobId, JobKind)> {
        let jobs = self.jobs.lock();
        let running = (jobs.iter().rev()).filter(|job| !job.0.state.lock().is_over());
        running
            .map(|job| (job.id(), job.about()))
            .find(|(_, about)| about.direction == Direction::Forward)
            .map(|(id, about)| (id, about.kind))
    }

    /// Goes on with what was asked for while something else was being undone.
    fn take_next(self: &Arc<Self>) {
        loop {
            let what = {
                let mut history = self.history.lock();
                if history.busy {
                    return;
                }
                history.next.pop_front()
            };
            let Some(what) = what else { return };
            self.take(what);
        }
    }

    fn take_back(self: &Arc<Self>, record: Record, direction: Direction) -> Job {
        let about = About {
            kind: record.kind,
            direction,
            items: 0,
            first: None,
            to: None,
        };
        let state = State::new(OnConflict::Ask, OnError::Ask, 0);
        let undoes = record.clone();
        self.launch(about, state, Some(undoes), move |_| {
            let plan = Plan {
                stages: vec![Stage {
                    works: vec![Work::Undo(record)],
                    in_order: false,
                }],
                ..Plan::default()
            };
            (plan, true)
        })
    }

    pub fn tell(&self, job: &Job) {
        let listeners = self.listeners.lock().clone();
        listeners.iter().for_each(|listener| listener(job));
    }

    pub fn has_record(&self, id: JobId) -> bool {
        self.history
            .lock()
            .undo
            .iter()
            .any(|record| record.job == id)
    }

    // The queue. Its lock is taken before that of a job, never the other way round.

    /// Whether a job may start. If not, it is started later.
    fn enter(&self, job: &Arc<Inner>, volumes: Vec<(VolumeKey, Location)>, now: bool) -> bool {
        if volumes.is_empty() {
            return true;
        }
        let mut queue = self.queue.lock();
        let others = queue.waiting.len();
        if !now && let Some(behind) = queue.blocked(&volumes, others) {
            {
                let mut state = job.state.lock();
                state.threads = 0;
                state.stop_clock();
                state.waiting = Some(behind);
            }
            queue.waiting.push_back(Waiting {
                job: job.clone(),
                volumes,
            });
            drop(queue);
            if job.ctl.is_cancelled() {
                Job(job.clone()).cancel(); // it came before there was anything to wake
            }
            job.changed();
            return false;
        }
        queue.working.push(Working {
            job: job.id,
            volumes,
            active: true,
        });
        true
    }

    /// Lets others work on the disks of a job that is paused or needs an answer.
    pub fn release(&self, job: &Arc<Inner>) {
        {
            let mut queue = self.queue.lock();
            if job.state.lock().is_working() && !job.ctl.is_paused() {
                return; // it went on in the meantime
            }
            for working in queue.working.iter_mut().filter(|w| w.job == job.id) {
                working.active = false;
            }
        }
        self.grant();
    }

    /// Takes the disks back, without waiting for whoever has started since.
    pub fn hold(&self, job: &Arc<Inner>) {
        let mut queue = self.queue.lock();
        for working in queue.working.iter_mut().filter(|w| w.job == job.id) {
            working.active = true;
        }
    }

    /// Starts whatever doesn't have to wait any longer.
    pub fn grant(&self) {
        self.grant_if(|_| false);
    }

    /// Starts a waiting job although its disk is busy.
    pub fn start_now(&self, job: &Arc<Inner>) {
        self.grant_if(|waiting| waiting.id == job.id);
    }

    fn grant_if(&self, regardless: impl Fn(&Inner) -> bool) {
        let mut start = Vec::new();
        let mut changed = Vec::new();
        {
            let mut queue = self.queue.lock();
            let mut at = 0;
            while at < queue.waiting.len() {
                let waiting = &queue.waiting[at];
                let job = waiting.job.clone();
                if job.ctl.is_paused() {
                    at += 1;
                    continue;
                }
                let behind = queue.blocked(&waiting.volumes, at);
                if behind.is_some() && !regardless(&job) {
                    let mut state = job.state.lock();
                    if state.waiting != behind && state.waiting.is_some() {
                        state.waiting = behind;
                        drop(state);
                        changed.push(job);
                    }
                    at += 1;
                    continue;
                }
                let Some(waiting) = queue.waiting.remove(at) else {
                    break;
                };
                let mut state = job.state.lock();
                if state.waiting.take().is_none() {
                    continue; // cancelled a moment ago, and already being written down
                }
                state.threads = 1;
                state.start_clock();
                drop(state);
                queue.working.push(Working {
                    job: job.id,
                    volumes: waiting.volumes,
                    active: true,
                });
                start.push(job);
            }
        }
        for job in start {
            job.spawn(Role::Lead);
            job.changed();
        }
        changed.iter().for_each(|job| job.changed());
    }

    /// A job is over: its disks are free, and it can be undone.
    fn over(&self, job: &Inner, record: Option<Record>, outcome: &Outcome) {
        {
            let mut queue = self.queue.lock();
            queue.working.retain(|working| working.job != job.id);
            queue.waiting.retain(|waiting| waiting.job.id != job.id);
        }
        let direction = job.about.lock().direction;
        let undoes = job.undoes.lock().take();
        let mut old = Vec::new();
        match (direction, undoes) {
            (Direction::Forward, _) => {
                if let Some(record) = record {
                    old = self.history.lock().did(record);
                }
            }
            // It can't even be read any more.
            (_, None) => self.history.lock().is_over(false, true),
            (direction, Some(undone)) => {
                let is_undo = direction == Direction::Undo;
                let changed = outcome
                    .problems
                    .iter()
                    .any(|problem| problem.kind == crate::ProblemKind::Changed);
                let gave_up = changed || outcome.no_undo.is_some();
                let complete = !gave_up
                    && !outcome.cancelled
                    && outcome.skipped == 0
                    && outcome.going.is_empty()
                    && outcome.problem_count == 0;
                let rest = match &record {
                    _ if gave_up || complete => {
                        undone.remove();
                        None
                    }
                    Some(record) => History::split(undone, self.journal.as_deref(), record),
                    None => Some(undone),
                };
                if let Some(mut rest) = rest {
                    rest.mark(is_undo);
                    old.extend(self.history.lock().add(rest, is_undo));
                }
                if let Some(mut record) = record {
                    record.mark(!is_undo);
                    old.extend(self.history.lock().add(record, !is_undo));
                }
                self.history.lock().is_over(complete, gave_up);
            }
        }
        old.into_iter().for_each(Record::remove);
        self.grant();
    }
}

impl Record {
    fn public(&self) -> Undo {
        Undo {
            kind: self.kind,
            job: self.job,
        }
    }
}

impl Queue {
    /// The first job that works on one of these disks, or waits for one of them since before number `upto`.
    fn blocked(&self, volumes: &[(VolumeKey, Location)], upto: usize) -> Option<(JobId, Location)> {
        let shared = |theirs: &[(VolumeKey, Location)]| {
            let mine = volumes.iter();
            mine.filter(|mine| theirs.iter().any(|their| their.0 == mine.0))
                .map(|mine| mine.1.clone())
                .next()
        };
        let working = self
            .working
            .iter()
            .filter(|working| working.active)
            .find_map(|working| Some((working.job, shared(&working.volumes)?)));
        working.or_else(|| {
            let before = self.waiting.iter().take(upto);
            before
                .filter(|waiting| !waiting.job.ctl.is_paused())
                .find_map(|waiting| Some((waiting.job.id, shared(&waiting.volumes)?)))
        })
    }
}

impl Inner {
    /// Turns a request into work. Touches disks, so it runs on the job's thread.
    fn prepare(self: &Arc<Self>, what: What) -> Plan {
        let mut plan = Plan::default();
        // Before anything is touched, and all of it: nobody chooses a share and three files and means that.
        if let Some(at) = what.takes_whole_drive() {
            self.state.lock().note(whole_drive(at));
            return plan;
        }
        let stage = |works, in_order| vec![Stage { works, in_order }];
        if let What::Recycle(items) | What::Delete(items) = &what
            && self.is_any_on_share(items)
        {
            plan.lanes = Some(Lanes::SHARE);
        }
        match what {
            What::Copy(items, to) => {
                self.plan_transfer(&mut plan, items, to, Goal::Copy);
            }
            What::Move(items, to) => {
                self.plan_transfer(&mut plan, items, to, Goal::Move);
            }
            What::Recycle(items) => {
                self.ctl.stats.add_total(items.len() as u64, 0);
                let items: Vec<_> = items
                    .into_iter()
                    .map(|source| {
                        plan.touch(source.at.parent());
                        item(source, Goal::Delete, Act::Recycle)
                    })
                    .collect();
                plan.stages = stage(vec![Work::Batch(items)], false);
            }
            What::Delete(items) => {
                let mut works = Vec::new();
                let mut batch: Vec<Item> = Vec::new();
                for source in items {
                    plan.touch(source.at.parent());
                    let caps = self.caps(&source.at);
                    let mut item = item(source, Goal::Delete, Act::Start);
                    if caps.is_none_or(|caps| caps.real_paths) {
                        works.push(Work::Item(Box::new(item)));
                        continue;
                    }
                    // A server deletes many in one request, if they are in one place.
                    self.ctl.stats.add_total(1, 0);
                    item.act = Act::RemoveTree;
                    item.how = How::Delete;
                    let same_place = batch
                        .last()
                        .is_none_or(|last| last.from.parent() == item.from.parent());
                    if !same_place || batch.len() == DELETE_AT_ONCE {
                        works.push(Work::Batch(std::mem::take(&mut batch)));
                    }
                    batch.push(item);
                }
                if !batch.is_empty() {
                    works.push(Work::Batch(batch));
                }
                plan.stages = stage(works, false);
            }
            What::Rename(items) => {
                let mut works = Vec::new();
                for (number, (source, name)) in items.into_iter().enumerate() {
                    let parent = source.at.parent();
                    plan.touch(parent.clone());
                    let mut item = item(source, Goal::Rename, Act::Start);
                    item.into = parent;
                    item.wanted = name;
                    item.root = Some(number);
                    works.push(Work::Item(Box::new(item)));
                }
                plan.stages = stage(works, true);
            }
            What::NewFolder(inside, name) => {
                plan.stages = stage(vec![new_item(&inside, name, Goal::NewFolder)], false);
                plan.touch(Some(inside));
            }
            What::NewFile(inside, name) => {
                plan.stages = stage(vec![new_item(&inside, name, Goal::NewFile)], false);
                plan.touch(Some(inside));
            }
        }
        plan
    }

    fn caps(&self, at: &Location) -> Option<Caps> {
        Some(self.tools.backends.for_location(at).ok()?.caps())
    }

    /// Whether anything is on a network drive. Asks once for each drive, because a drive can take a moment to answer.
    fn is_any_on_share(&self, items: &[Source]) -> bool {
        let mut roots = Vec::new();
        items.iter().any(|item| {
            let Some(root) = item.at.local().map(LocalPath::root) else {
                return false;
            };
            if roots.last() == Some(&root) || roots.contains(&root) {
                return false;
            }
            roots.push(root);
            self.caps(&item.at).is_some_and(is_share)
        })
    }

    fn plan_transfer(&self, plan: &mut Plan, items: Vec<Source>, to: Location, goal: Goal) {
        let backends = &self.tools.backends;
        let mut can_rename = true;
        let (mut seeks, mut elsewhere, mut on_share) = (false, false, false);
        let mut look = |at: &Location| {
            let Ok(backend) = backends.for_location(at) else {
                return None; // the items will say what is wrong
            };
            let caps = backend.caps();
            can_rename &= caps.rename;
            seeks |= caps.seek_penalty;
            on_share |= is_share(caps);
            elsewhere |= caps.remote && !is_share(caps);
            Some((backend.volume(at), at.clone()))
        };
        plan.touch(Some(to.clone()));
        let target = look(&to);
        plan.adds_to_share = self.caps(&to).is_some_and(is_share);
        let mut volumes: Vec<_> = target.iter().cloned().collect();
        let mut from: Vec<Location> = Vec::new();
        for source in &items {
            let folder = source.at.parent().unwrap_or_else(|| source.at.clone());
            if from.last() == Some(&folder) || from.contains(&folder) {
                continue;
            }
            if goal == Goal::Move {
                plan.touch(Some(folder.clone()));
            }
            volumes.extend(look(&folder));
            from.push(folder);
        }
        let one_volume = volumes.windows(2).all(|pair| pair[0].0 == pair[1].0);
        let copies = goal == Goal::Copy || !can_rename || !one_volume;
        let known = items.iter().map(|source| match &source.entry {
            Some(entry) if !entry.kind.is_container() => Some(entry.size),
            _ => None,
        });
        let bytes = known.sum::<Option<u64>>();
        let is_small =
            !seeks && items.len() <= SMALL_JOB.0 && bytes.is_some_and(|bytes| bytes <= SMALL_JOB.1);
        if copies && !is_small {
            let mut different: Vec<(VolumeKey, Location)> = Vec::new();
            for volume in volumes {
                if different.iter().all(|other| other.0 != volume.0) {
                    different.push(volume);
                }
            }
            plan.volumes = different;
        }
        plan.lanes = Some(match () {
            _ if seeks => Lanes::HDD,
            _ if elsewhere => Lanes::NETWORK,
            _ if on_share => Lanes::SHARE,
            _ => Lanes::SSD,
        });
        let works = items.into_iter().enumerate().map(|(number, source)| {
            let mut item = item(source, goal, Act::Start);
            item.into = Some(to.clone());
            item.root = Some(number);
            Work::Item(Box::new(item))
        });
        plan.stages = vec![Stage {
            works: works.collect(),
            in_order: false,
        }];
    }

    /// The last thread of a job writes down how it ended.
    pub fn finish(self: &Arc<Self>) {
        self.ctl.stats.finish_total();
        let journal = self.journal.lock().take();
        let not_undoable = journal.as_ref().map_or(0, Journal::lost);
        let (undo, record) =
            journal.map_or_else(Default::default, |journal| journal.finish(self.id));
        let progress = self.ctl.stats.read();
        let outcome = {
            let mut state = self.state.lock();
            state.stop_clock();
            debug_assert!(state.is_at_rest(), "a thread is still counted in a folder");
            Outcome {
                cancelled: self.ctl.is_cancelled(),
                items: progress.items_done,
                bytes: progress.bytes_done,
                skipped: state.skipped,
                going: std::mem::take(&mut state.going),
                took: state.active(),
                problems: std::mem::take(&mut state.problems),
                problem_count: state.problem_count,
                results: std::mem::take(&mut state.results)
                    .into_iter()
                    .flatten()
                    .collect(),
                folders: std::mem::take(&mut state.folders),
                no_undo: state.no_undo,
                undo,
                not_undoable,
            }
        };
        // First the undo, then the news: whoever hears of the end may ask for it.
        let engine = self.keeps.lock().take();
        if let Some(engine) = &engine {
            engine.over(self, record, &outcome);
            engine.take_next();
        }
        {
            let mut state = self.state.lock();
            state.outcome = Some(outcome);
            state.threads = 0;
        }
        self.changed();
    }

    pub fn external(self: &Arc<Self>, run: RunExternal) {
        let external = External { job: self.clone() };
        if let Err(e) = run(&external)
            && !self.ctl.is_cancelled()
        {
            let at = self.about.lock().first.clone();
            let kind = crate::ProblemKind::of(&e);
            let problem = Problem::new(kind, at.unwrap_or(Location::Home), e);
            self.state.lock().note(problem);
        }
    }
}

/// Whether something is on a network drive, and not in S3.
fn is_share(caps: Caps) -> bool {
    caps.remote && caps.real_paths
}

fn whole_drive(at: &Location) -> Problem {
    let why = "a whole drive, share or bucket is never deleted, moved or renamed";
    let error = Error::other(why).at(at);
    Problem::new(crate::ProblemKind::WholeDrive, at.clone(), error)
}

fn item(source: Source, goal: Goal, act: Act) -> Item {
    let name = source.at.file_name().unwrap_or_default();
    let mut item = Item::new(goal, act, source.at, None, name);
    if let Some(entry) = source.entry {
        item.entry = entry;
        item.known = true;
    }
    item
}

fn new_item(inside: &Location, name: bex_core::name::Name, goal: Goal) -> Work {
    let mut item = Item::new(goal, Act::Start, inside.clone(), Some(inside.clone()), name);
    item.root = Some(0);
    Work::Item(Box::new(item))
}

impl Plan {
    fn touch(&mut self, folder: Option<Location>) {
        if let Some(folder) = folder
            && self.folders.last() != Some(&folder)
            && !self.folders.contains(&folder)
        {
            self.folders.push(folder);
        }
    }
}

pub(crate) type RunExternal = Box<dyn FnOnce(&External) -> Result<()> + Send>;

/// What [`Engine::run`] gives to work that another engine does.
pub struct External {
    job: Arc<Inner>,
}

impl External {
    /// Counters, pause and cancel. When all the work has been found, call `ctl().stats.finish_total()`.
    pub fn ctl(&self) -> &JobCtl {
        &self.job.ctl
    }

    /// Notes something new, so that undo moves it to the Recycle Bin. For a folder with everything in it, once is enough,
    /// when it is complete: this looks through it, and undo does nothing if anything in it has changed since. Blocks.
    pub fn made(&self, at: &Location, entry: &Entry) {
        if at.local().is_some() {
            let is = Facts::of(entry);
            if is != Facts::Folder {
                let at = Key(at.clone());
                self.job.record(Step::Made { at, is });
            } else {
                self.job.record_tree(at);
            }
        } else {
            self.job.record(Step::InS3);
        }
        self.job.state.lock().results.push(Some(at.clone()));
    }

    /// Notes a file that took the place of another one, which is gone for good. An undo leaves it, because without it
    /// nothing at all would have the name.
    pub fn replaced(&self, at: &Location) {
        self.job.record(Step::Lost {
            at: Key(at.clone()),
        });
        if at.local().is_none() {
            self.job.record(Step::InS3);
        }
    }

    /// Asks the person, all of it in one dialog, and blocks until they have answered. Meanwhile the job counts as one
    /// that needs an answer, and its clock stands.
    ///
    /// There is one answer for each question, in the same order, and always one of those that [`Ask`] names. Where the
    /// person has decided for all conflicts of this job already, that answer comes at once. `ReplaceOlder` never comes:
    /// the engine makes `Replace` or `Skip` of it, by the dates in the question. What `Skip` means is for the caller to
    /// say: for a password, usually the end.
    ///
    /// `Err` only when the job was cancelled.
    pub fn ask(&self, questions: Vec<Ask>) -> Result<Vec<Answer>> {
        self.job.ask_and_wait(questions)
    }

    /// Notes items that the person chose to leave out. They must not be in the totals yet.
    pub fn skipped(&self, items: u64) {
        self.job.ctl.stats.add_total(items, 0);
        self.job.state.lock().skipped += items;
    }

    /// Notes an item that could not be done.
    pub fn problem(&self, at: &Location, error: Error) {
        let kind = crate::ProblemKind::of(&error);
        let mut state = self.job.state.lock();
        state.skipped += 1;
        state.note(Problem::new(kind, at.clone(), error));
    }
}
