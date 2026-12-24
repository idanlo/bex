//! What the views know about the operations: one entity for the whole program, over the engine.
//!
//! The engine calls from its own threads when a job starts, asks or ends. That wakes this entity through a channel.
//! Progress is polled, and only while a job runs: the timer is made for the next moment at which something changes, and
//! when nothing will, there is none. That is what keeps an idle Bex at zero CPU with the flyout open.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant},
};

use bex_core::Location;
use bex_ops::{
    About, Ask, Direction, Engine, Job, JobId, NoUndo, Outcome, Phase, QuestionId, Request, Status,
    Undoable,
};
use bex_platform::Services;
use bex_ui::motion;
use futures::{StreamExt as _, channel::mpsc};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, Global, SharedString,
    Task, WindowId,
};

use crate::text::{self, TimeLeft, Words};

/// Under this, an operation only leaves a line in the status bar.
const SHOWS_AFTER: Duration = Duration::from_millis(500);
/// From here on the flyout opens by itself.
pub(crate) const OPENS_AFTER: Duration = Duration::from_secs(2);
/// How long the result stays in the status bar.
const NOTICE: Duration = Duration::from_secs(8);
/// How long a finished operation stays in the flyout.
const STAYS: Duration = Duration::from_secs(10);
/// The same for one with problems.
const STAYS_WITH_PROBLEMS: Duration = Duration::from_secs(300);
/// Between two looks at the counters.
const POLL: Duration = Duration::from_millis(100);
/// The same while only the small meter in the status bar shows them.
const POLL_CLOSED: Duration = Duration::from_millis(250);
/// A question that comes this soon after the person did something opens its dialog by itself. Later the person is
/// likely to be typing somewhere else, and a dialog that takes the keyboard would take the next Enter as an answer.
const STILL_THERE: Duration = Duration::from_secs(5);
/// How many jobs are remembered by name, for "Undid move of 12 items". The engine keeps fifty steps.
const REMEMBERED: usize = 128;

/// The time. Tests move it forward instead of waiting.
pub(crate) fn now() -> Instant {
    #[cfg(test)]
    return Instant::now() + SKEW.get();
    #[cfg(not(test))]
    Instant::now()
}

#[cfg(test)]
thread_local! {
    /// How far the tests are ahead.
    pub(crate) static SKEW: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

/// Something happened that other crates want to know.
#[derive(Clone, Debug)]
pub enum OperationsEvent {
    /// A job is over. Files tabs use [`Outcome::folders`] and [`Outcome::results`] to show what is new.
    Finished {
        /// The job.
        job: Job,
        /// How it ended.
        outcome: Outcome,
    },
    /// Which files are cut has changed. See [`crate::is_cut`].
    CutChanged,
}

/// What a job worked on, also for the sentences about undoing it.
#[derive(Clone, Debug)]
pub(crate) struct Subject {
    /// "12 items", or the name of the only one.
    pub what: SharedString,
    /// How many files stay as they are when it is undone, because they replaced another one or are gone for good.
    pub stays: u64,
}

/// One job as the flyout shows it.
pub(crate) struct Row {
    pub job: Job,
    pub about: About,
    pub subject: Subject,
    pub status: Status,
    pub outcome: Option<Outcome>,
    pub left: TimeLeft,
    /// The window it was started in. Its questions appear there.
    pub window: Option<WindowId>,
    started: Instant,
    finished: Option<Instant>,
    /// When the person last had to do with it.
    touched: Instant,
    /// The flyout has opened by itself for it.
    pub opened: bool,
    /// The latest question the person has been shown, in the dialog or by opening the flyout. What comes after it is
    /// new.
    shown: Option<QuestionId>,
    /// "Decide later" was the last answer.
    put_off: bool,
}

impl Row {
    fn new(job: Job, subject: Subject, window: Option<WindowId>) -> Self {
        let now = now();
        Self {
            about: job.about(),
            status: job.status(),
            subject,
            outcome: None,
            left: TimeLeft::default(),
            window,
            started: now,
            finished: None,
            touched: now,
            opened: false,
            shown: None,
            put_off: false,
            job,
        }
    }

    pub fn id(&self) -> JobId {
        self.job.id()
    }

    pub fn is_over(&self) -> bool {
        self.finished.is_some()
    }

    pub fn has_problems(&self) -> bool {
        self.outcome
            .as_ref()
            .is_some_and(|outcome| outcome.problem_count > 0)
    }

    pub fn needs_answer(&self) -> bool {
        self.status.phase == Phase::NeedsAnswer
    }

    /// Whether it waits for an answer to something the person has not been shown yet.
    pub fn has_new_question(&self) -> bool {
        self.needs_answer() && self.job.latest_question() > self.shown
    }

    /// The person sees its questions now.
    pub fn questions_shown(&mut self) {
        self.shown = self.job.latest_question();
        self.opened = true;
    }

    /// The dialog is gone. If it was not put off, a question that it did not show is still to be asked: the dialog for
    /// names that are taken shows no problems.
    pub fn questions_closed(&mut self) {
        self.shown = if self.put_off {
            self.job.latest_question()
        } else {
            None
        };
    }

    /// "Decide later": what else it asks waits in the flyout as well.
    pub fn put_off(&mut self) {
        self.put_off = true;
    }

    /// Whether it has been there long enough to be shown.
    fn is_shown(&self) -> bool {
        self.is_over()
            || self.needs_answer()
            || now().saturating_duration_since(self.started) >= SHOWS_AFTER
    }

    /// Long enough for the flyout to open by itself.
    pub fn is_long(&self) -> bool {
        !self.is_over() && now().saturating_duration_since(self.started) >= OPENS_AFTER
    }

    /// The person started or answered it a moment ago and is still looking.
    pub fn is_fresh(&self) -> bool {
        !self.put_off && now().saturating_duration_since(self.touched) < STILL_THERE
    }

    pub fn title(&self) -> SharedString {
        text::title(
            &self.about,
            &self.subject.what,
            &self.status.phase,
            self.outcome.as_ref(),
        )
        .into()
    }

    pub fn second_line(&self, words: &Words) -> SharedString {
        text::second_line(
            &self.about,
            self.subject.stays,
            &self.status,
            self.outcome.as_ref(),
            words,
        )
        .into()
    }

    /// When it leaves the flyout.
    fn leaves(&self) -> Option<Instant> {
        let stays = if self.has_problems() {
            STAYS_WITH_PROBLEMS
        } else {
            STAYS
        };
        Some(self.finished? + stays)
    }

    /// It is fading out.
    pub fn is_leaving(&self) -> bool {
        self.leaves().is_some_and(|at| at <= now())
    }
}

/// What the button behind a notice does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoticeAction {
    Undo(JobId),
    Redo,
    /// Opens the flyout.
    Show,
    /// Bex doesn't close when everything is done.
    KeepOpen,
}

/// The line in the status bar about what just happened.
#[derive(Clone, Debug)]
pub(crate) struct Notice {
    pub window: Option<WindowId>,
    pub text: SharedString,
    pub action: Option<NoticeAction>,
    pub failed: bool,
    until: Instant,
}

/// The operations of this program. Get it with [`operations`](crate::operations) to observe it or to subscribe to
/// [`OperationsEvent`].
pub struct Operations {
    pub(crate) engine: Engine,
    pub(crate) services: Services,
    pub(crate) words: Words,
    /// Newest first.
    rows: Vec<Row>,
    notice: Option<Notice>,
    /// Every job that has been in the list, so that none is told about twice.
    known: HashSet<JobId>,
    /// What the last jobs worked on, the oldest first.
    subjects: VecDeque<(JobId, Subject)>,
    /// "Finish, then close": the window that closes when nothing runs any more.
    pub(crate) closing: Option<WindowId>,
    /// How many flyouts are open.
    pub(crate) watched: usize,
    /// What is cut, by [`Location::folder_key`].
    pub(crate) cut: HashSet<String>,
    pub(crate) can_paste: bool,
    /// Pasted files that were cut elsewhere, by the job that moves them.
    pub(crate) pasted: HashMap<JobId, bex_platform::FilesOnClipboard>,
    timer: Option<Task<()>>,
    _changes: Task<()>,
    pub(crate) clipboard: Option<(bex_platform::Registration, Task<()>)>,
}

impl EventEmitter<OperationsEvent> for Operations {}

struct Handle(Entity<Operations>);
impl Global for Handle {}

/// See [`crate::init`].
pub(crate) fn init(services: &Services, engine: &Engine, cx: &mut App) {
    let (engine, services) = (engine.clone(), services.clone());
    let operations = cx.new(|cx| Operations::new(engine, services, cx));
    cx.set_global(Handle(operations.clone()));
    cx.on_window_closed(move |cx, id| {
        let next = cx.windows().first().map(AnyWindowHandle::window_id);
        operations.update(cx, |operations, cx| {
            operations.window_closed(id, next);
            cx.notify();
        });
    })
    .detach();
}

/// The entity, once [`crate::init`] has run.
pub(crate) fn get(cx: &App) -> Option<Entity<Operations>> {
    cx.try_global::<Handle>().map(|handle| handle.0.clone())
}

impl Operations {
    fn new(engine: Engine, services: Services, cx: &mut Context<Self>) -> Self {
        let (wake, mut changes) = mpsc::unbounded();
        engine.on_change(move |job| {
            // GPUI's test scheduler allows no other thread to wake it. The tests call `follow` themselves.
            if cfg!(not(test)) {
                // Fails only when Bex is closing.
                wake.unbounded_send(job.clone()).ok();
            }
        });
        let changes = cx.spawn(async move |this, cx| {
            while let Some(job) = changes.next().await {
                let alive = this.update(cx, |operations: &mut Self, cx| {
                    operations.job_changed(&job, cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        Self {
            words: Words::new(services.format.clone()),
            engine,
            services,
            rows: Vec::new(),
            notice: None,
            known: HashSet::new(),
            subjects: VecDeque::new(),
            closing: None,
            watched: 0,
            cut: HashSet::new(),
            can_paste: false,
            pasted: HashMap::new(),
            timer: None,
            _changes: changes,
            clipboard: None,
        }
    }

    // What the views ask

    /// What the flyout shows, the newest first.
    pub(crate) fn rows(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter().filter(|row| row.is_shown())
    }

    pub(crate) fn row(&self, id: JobId) -> Option<&Row> {
        self.rows.iter().find(|row| row.id() == id)
    }

    pub(crate) fn row_mut(&mut self, id: JobId) -> Option<&mut Row> {
        self.rows.iter_mut().find(|row| row.id() == id)
    }

    pub(crate) fn notice_in(&self, window: WindowId) -> Option<Notice> {
        if self.closing == Some(window) {
            // It stays, because a window that closes by itself later must not come as a surprise.
            return Some(Notice {
                window: self.closing,
                text: "Bex closes when this is done.".into(),
                action: Some(NoticeAction::KeepOpen),
                failed: false,
                until: now(),
            });
        }
        let notice = self.notice.as_ref();
        notice
            .filter(|notice| notice.window.is_none_or(|at| at == window))
            .cloned()
    }

    /// Running, waiting, paused and asking ones that have been there long enough to be mentioned.
    pub(crate) fn unfinished(&self) -> usize {
        self.rows().filter(|row| !row.is_over()).count()
    }

    /// Those of them that do nothing until the person answers.
    pub(crate) fn asking(&self) -> usize {
        self.rows().filter(|row| row.needs_answer()).count()
    }

    /// Every job that is not over, also one that started a moment ago.
    pub(crate) fn all_unfinished(&self) -> usize {
        self.rows.iter().filter(|row| !row.is_over()).count()
    }

    /// Finished ones that have something to say.
    pub(crate) fn problems(&self) -> usize {
        self.rows
            .iter()
            .filter_map(|row| row.outcome.as_ref())
            .map(|outcome| outcome.problem_count)
            .sum()
    }

    /// How many names are taken where things go, while the only operation finds that out.
    pub(crate) fn comparing(&self) -> Option<u64> {
        let mut running = self.rows().filter(|row| !row.is_over());
        let only = running.next().filter(|_| running.next().is_none())?;
        only.status.comparing
    }

    /// How far all of them are together. `None` while one still counts.
    pub(crate) fn fraction(&self) -> Option<f32> {
        self.engine.overview().fraction
    }

    // What the person does

    /// Hands a job to the engine and remembers where it was asked for.
    pub(crate) fn start(
        &mut self,
        request: Request,
        window: Option<WindowId>,
        cx: &mut Context<Self>,
    ) -> Job {
        let job = self.engine.start(request);
        self.adopt(job, None, window, cx)
    }

    /// Takes a job into the list that is not in it yet.
    fn adopt(
        &mut self,
        job: Job,
        subject: Option<Subject>,
        window: Option<WindowId>,
        cx: &mut Context<Self>,
    ) -> Job {
        // An undo knows how much it takes back only when it has read its journal. What it takes back has a name.
        let subject = subject
            .or_else(|| self.subject_of(job.takes_back()?))
            .unwrap_or_else(|| Subject {
                what: text::what(&job.about(), &self.words).into(),
                stays: 0,
            });
        self.known.insert(job.id());
        self.remember(job.id(), subject.clone());
        self.rows.insert(0, Row::new(job.clone(), subject, window));
        self.refresh(cx);
        job
    }

    /// Notes in which window a job was started that another crate started. The engine may have told about it before.
    pub(crate) fn take_over(&mut self, job: &Job, window: WindowId, cx: &mut Context<Self>) {
        if let Some(row) = self.row_mut(job.id()) {
            row.window = Some(window);
            cx.notify();
        } else if !self.known.contains(&job.id()) {
            self.adopt(job.clone(), None, Some(window), cx);
        } // else it is over, and has been told
    }

    fn remember(&mut self, job: JobId, subject: Subject) {
        if let Some((_, known)) = self.subjects.iter_mut().find(|(id, _)| *id == job) {
            *known = subject;
            return;
        }
        if self.subjects.len() >= REMEMBERED {
            self.subjects.pop_front();
        }
        self.subjects.push_back((job, subject));
    }

    fn subject_of(&self, job: JobId) -> Option<Subject> {
        self.subjects
            .iter()
            .rev()
            .find(|(id, _)| *id == job)
            .map(|(_, subject)| subject.clone())
    }

    /// Undoes the latest job, or this one. False when there is nothing to undo, and while another undo runs: the engine
    /// does this one after it, and tells when it starts.
    pub(crate) fn undo(
        &mut self,
        job: Option<JobId>,
        window: Option<WindowId>,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = job.or_else(|| self.engine.next_undo().map(|next| next.job));
        let subject = target.and_then(|target| self.subject_of(target));
        let undoing = match job {
            Some(job) => self.engine.undo_job(job),
            None => self.engine.undo(),
        };
        let Some(undoing) = undoing else {
            return false;
        };
        self.notice = None;
        self.adopt(undoing, subject, window, cx);
        true
    }

    /// Does again what was undone last.
    pub(crate) fn redo(&mut self, window: Option<WindowId>, cx: &mut Context<Self>) -> bool {
        let next = self.engine.next_redo().map(|next| next.job);
        let subject = next.and_then(|next| self.subject_of(next));
        let Some(job) = self.engine.redo() else {
            return false;
        };
        self.notice = None;
        self.adopt(job, subject, window, cx);
        true
    }

    /// The person did something with this job: its next question may take the keyboard again.
    pub(crate) fn touch(&mut self, id: JobId) {
        if let Some(row) = self.row_mut(id) {
            row.touched = now();
            row.put_off = false;
        }
    }

    /// Takes a finished job out of the flyout.
    pub(crate) fn dismiss(&mut self, id: JobId, cx: &mut Context<Self>) {
        self.rows.retain(|row| row.id() != id || !row.is_over());
        self.engine.dismiss(id);
        self.refresh(cx);
    }

    /// Says something in the status bar that is not about a job: "S3 items can't be cut."
    pub(crate) fn say(
        &mut self,
        text: impl Into<SharedString>,
        window: Option<WindowId>,
        cx: &mut Context<Self>,
    ) {
        self.notice = Some(Notice {
            window,
            text: text.into(),
            action: None,
            failed: true,
            until: now() + NOTICE,
        });
        self.schedule(cx);
        cx.notify();
    }

    fn window_closed(&mut self, id: WindowId, next: Option<WindowId>) {
        for row in self.rows.iter_mut().filter(|row| row.window == Some(id)) {
            row.window = next;
            row.shown = None;
        }
        self.closing.take_if(|closing| *closing == id);
    }

    // What the engine does

    fn job_changed(&mut self, job: &Job, cx: &mut Context<Self>) {
        // Extracting and compressing start in other crates, and so does what the Files tab does. A job on another thread
        // can be over before this hears of it, and is told about all the same.
        if !self.known.contains(&job.id()) {
            let window = cx.active_window().map(|window| window.window_id());
            self.adopt(job.clone(), None, window, cx);
        } else {
            self.refresh(cx);
        }
    }

    /// Looks at every job that is not over, and lets go of those that were there long enough.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        let now = now();
        let mut finished = Vec::new();
        for row in self.rows.iter_mut().filter(|row| row.finished.is_none()) {
            row.status = row.job.status();
            row.about = row.job.about();
            match row.status.phase {
                Phase::Running => row.left.update(row.status.active, row.status.remaining),
                _ => row.left.clear(),
            }
            if row.status.phase.is_over() {
                row.outcome = row.job.outcome();
                row.finished = Some(now);
                if let Some(what) = row
                    .outcome
                    .as_ref()
                    .and_then(|outcome| text::what_was_done(&row.about, outcome, &self.words))
                {
                    row.subject.what = what.into();
                }
                if row.about.direction == Direction::Forward {
                    row.subject.stays = row.outcome.as_ref().map_or(0, text::stays);
                }
                finished.push(row.id());
            }
        }
        for id in finished {
            self.finished(id, cx);
        }
        self.name_disks(cx);
        // The fade takes a moment more.
        let gone = |row: &Row| {
            row.leaves()
                .is_some_and(|at| at + motion::DURATION_DIALOG_OUT <= now)
        };
        for row in self.rows.iter().filter(|row| gone(row)) {
            self.engine.dismiss(row.id());
        }
        self.rows.retain(|row| !gone(row));
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.until <= now)
        {
            self.notice = None;
        }
        self.schedule(cx);
        cx.notify();
    }

    fn finished(&mut self, id: JobId, cx: &mut Context<Self>) {
        let Some(row) = self.row(id) else { return };
        let (job, window, subject) = (row.job.clone(), row.window, row.subject.clone());
        let quick = now().saturating_duration_since(row.started) < SHOWS_AFTER;
        let outcome = row.outcome.clone().unwrap_or_default();
        let failed = outcome.problem_count > 0;
        let action = if let Some(why) = outcome.no_undo {
            // Where it can be cancelled.
            (why == NoUndo::NotFinished).then_some(NoticeAction::Show)
        } else if failed {
            (outcome.problem_count > 1 || row.about.direction == Direction::Forward)
                .then_some(NoticeAction::Show)
        } else if row.about.direction == Direction::Undo {
            // What an undo had to delete for good doesn't come back.
            (outcome.undo != Undoable::No).then_some(NoticeAction::Redo)
        } else {
            job.can_undo().then_some(NoticeAction::Undo(id))
        };
        let text = text::notice(
            &row.about,
            &subject.what,
            subject.stays,
            &outcome,
            &self.words,
        );
        let done = text::what_was_stopped(&row.about, &outcome, &self.words);
        if let Some(text) = text {
            self.notice = Some(Notice {
                window,
                text: text.into(),
                action,
                failed: failed || outcome.no_undo.is_some(),
                until: now() + NOTICE,
            });
        }
        // Nobody has seen it yet, and the line in the status bar says it all.
        if quick && !failed {
            self.rows.retain(|row| row.id() != id);
            self.engine.dismiss(id);
        }
        // Undoing it is about what was done until then.
        let what = done.map_or(subject.what, SharedString::from);
        self.remember(id, Subject { what, ..subject });
        self.cut_was_pasted(id, &outcome);
        if self.closing.is_some() {
            self.close_when_done(failed, cx);
        }
        cx.emit(OperationsEvent::Finished { job, outcome });
    }

    /// Asks once per disk what it is called, for "Waiting for another operation on Projects (P:)". On a worker,
    /// because a disk may have to wake up.
    fn name_disks(&mut self, cx: &mut Context<Self>) {
        let mut unknown = Vec::new();
        for row in self.rows.iter().filter(|row| row.finished.is_none()) {
            if let Phase::Waiting { at, .. } = &row.status.phase {
                unknown.push(at.clone());
            }
            unknown.extend(row.status.lost.clone());
            if row.status.questions > 0 {
                unknown.extend(row.about.to.clone());
                unknown.extend(row.about.first.clone());
                // An undo says neither. The question whether to delete the copies for good names their disk.
                if row.about.direction != Direction::Forward
                    && let Some(asks) = row.job.questions().into_iter().next()
                    && let Ask::Problem(problem) = asks.ask
                {
                    unknown.push(problem.at);
                }
            }
        }
        for at in unknown {
            if self.words.knows_disk(&at) {
                continue;
            }
            // Until the answer is there. It also keeps it from being asked twice.
            self.words.name_disk(&at, text::disk_of(&at), false);
            let places = self.services.places.clone();
            let place = at.clone();
            let name = cx.background_spawn(async move { disk_name(&*places, &place) });
            cx.spawn(async move |this, cx| {
                if let Some((name, is_network)) = name.await {
                    this.update(cx, |operations, cx| {
                        operations.words.name_disk(&at, name, is_network);
                        cx.notify();
                    })
                    .ok();
                }
            })
            .detach();
        }
    }

    /// Makes the timer for the next moment at which something on the screen changes.
    fn schedule(&mut self, cx: &mut Context<Self>) {
        let now = now();
        let mut next: Option<Duration> = None;
        let mut within = |time: Duration| next = Some(next.map_or(time, |next| next.min(time)));
        for row in &self.rows {
            if let Some(leaves) = row.leaves() {
                within(if leaves > now {
                    leaves - now
                } else {
                    (leaves + motion::DURATION_DIALOG_OUT).saturating_duration_since(now)
                });
                continue;
            }
            match row.status.phase {
                Phase::Running | Phase::Stopping if self.watched > 0 => within(POLL),
                Phase::Running | Phase::Stopping if row.is_shown() => within(POLL_CLOSED),
                Phase::Running | Phase::Stopping => within(POLL),
                _ => {}
            }
            // One that waits becomes visible without the engine saying anything.
            let age = now.saturating_duration_since(row.started);
            for at in [SHOWS_AFTER, OPENS_AFTER] {
                if age < at {
                    within(at - age);
                }
            }
        }
        if let Some(notice) = &self.notice {
            within(notice.until.saturating_duration_since(now));
        }
        // A little late rather than a moment early, which would only make another timer.
        self.timer = next.map(|time| {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(time + Duration::from_millis(1))
                    .await;
                this.update(cx, |operations, cx| operations.refresh(cx))
                    .ok();
            })
        });
    }

    /// Takes in everything the engine would have said by now.
    #[cfg(test)]
    pub(crate) fn follow(&mut self, cx: &mut Context<Self>) {
        for job in self.engine.jobs() {
            self.job_changed(&job, cx);
        }
        self.refresh(cx);
    }

    /// Whether a timer is running: false when Bex is idle.
    #[cfg(test)]
    pub(crate) fn is_waiting_for_time(&self) -> bool {
        self.timer.is_some()
    }
}

/// "Projects (P:)", and whether that is a share with a letter. **Blocks.**
fn disk_name(places: &dyn bex_platform::Places, at: &Location) -> Option<(String, bool)> {
    let path = at.local()?;
    let root = text::disk_of(at);
    let drive = places
        .drives()
        .into_iter()
        .find(|drive| text::disk_of(&Location::Local(drive.root.clone())) == root)?;
    let info = places.volume_info(path).ok();
    let is_network = drive.kind == bex_platform::DriveKind::Network;
    Some((drive.display_name(info.as_ref()), is_network))
}
