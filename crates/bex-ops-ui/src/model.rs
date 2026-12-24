//! What the views know about the operations: one entity for the whole program, over the engine.
//!
//! The engine calls from its own threads when a job starts, asks or ends. That wakes this entity through a channel.
//! Progress is polled, and only while a job runs: the timer is made for the next moment at which something changes, and
//! when nothing will, there is none. That is what keeps an idle Bex at zero CPU with the flyout open.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use bex_core::Location;
use bex_ops::{About, Direction, Engine, Job, JobId, Outcome, Phase, Request, Status};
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
fn now() -> Instant {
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

/// One job as the flyout shows it.
pub(crate) struct Row {
    pub job: Job,
    pub about: About,
    /// "12 items", or the name of the only one.
    pub what: SharedString,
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
    /// The dialog for the questions that are open now has been shown.
    pub asked: bool,
}

impl Row {
    fn new(job: Job, what: SharedString, window: Option<WindowId>) -> Self {
        let now = now();
        Self {
            about: job.about(),
            status: job.status(),
            what,
            outcome: None,
            left: TimeLeft::default(),
            window,
            started: now,
            finished: None,
            touched: now,
            opened: false,
            asked: false,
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
        now().saturating_duration_since(self.touched) < STILL_THERE
    }

    pub fn title(&self) -> SharedString {
        text::title(
            &self.about,
            &self.what,
            &self.status.phase,
            self.outcome.as_ref(),
        )
        .into()
    }

    pub fn second_line(&self, words: &Words) -> SharedString {
        text::second_line(&self.about, &self.status, self.outcome.as_ref(), words).into()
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
    /// What finished jobs worked on, the oldest first.
    names: Vec<(JobId, SharedString)>,
    /// How many flyouts are open.
    pub(crate) watched: usize,
    pub(crate) cut: Vec<Location>,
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
            names: Vec::new(),
            watched: 0,
            cut: Vec::new(),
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

    pub(crate) fn notice_in(&self, window: WindowId) -> Option<&Notice> {
        self.notice
            .as_ref()
            .filter(|notice| notice.window.is_none_or(|at| at == window))
    }

    /// Running, waiting, paused and asking ones that have been there long enough to be mentioned.
    pub(crate) fn unfinished(&self) -> usize {
        self.rows().filter(|row| !row.is_over()).count()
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
        what: Option<SharedString>,
        window: Option<WindowId>,
        cx: &mut Context<Self>,
    ) -> Job {
        // An undo knows how much it takes back only when it has read its journal. What it takes back has a name.
        let what = what
            .or_else(|| self.name_of(job.takes_back()?))
            .unwrap_or_else(|| text::what(&job.about(), &self.words).into());
        self.remember(job.id(), what.clone());
        self.rows.insert(0, Row::new(job.clone(), what, window));
        self.refresh(cx);
        job
    }

    /// Notes in which window a job was started that another crate started. The engine may have told about it before.
    pub(crate) fn take_over(&mut self, job: &Job, window: WindowId, cx: &mut Context<Self>) {
        if let Some(row) = self.row_mut(job.id()) {
            row.window = Some(window);
            cx.notify();
        } else if self.name_of(job.id()).is_none() {
            self.adopt(job.clone(), None, Some(window), cx);
        } // else it is over, and has been told
    }

    fn remember(&mut self, job: JobId, what: SharedString) {
        if self.names.len() >= REMEMBERED {
            self.names.remove(0);
        }
        self.names.push((job, what));
    }

    fn name_of(&self, job: JobId) -> Option<SharedString> {
        self.names
            .iter()
            .rev()
            .find(|(id, _)| *id == job)
            .map(|(_, what)| what.clone())
    }

    /// Undoes the latest job, or this one. False when there is nothing to undo.
    pub(crate) fn undo(
        &mut self,
        job: Option<JobId>,
        window: Option<WindowId>,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = job.or_else(|| self.engine.next_undo().map(|next| next.job));
        let what = target.and_then(|target| self.name_of(target));
        let undoing = match job {
            Some(job) => self.engine.undo_job(job),
            None => self.engine.undo(),
        };
        let Some(undoing) = undoing else {
            return false;
        };
        self.notice = None;
        self.adopt(undoing, what, window, cx);
        true
    }

    /// Does again what was undone last.
    pub(crate) fn redo(&mut self, window: Option<WindowId>, cx: &mut Context<Self>) -> bool {
        let next = self.engine.next_redo().map(|next| next.job);
        let what = next.and_then(|next| self.name_of(next));
        let Some(job) = self.engine.redo() else {
            return false;
        };
        self.notice = None;
        self.adopt(job, what, window, cx);
        true
    }

    /// The person did something with this job: its next question may take the keyboard again.
    pub(crate) fn touch(&mut self, id: JobId) {
        if let Some(row) = self.row_mut(id) {
            row.touched = now();
            row.asked = false;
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
            row.asked = false;
        }
    }

    // What the engine does

    fn job_changed(&mut self, job: &Job, cx: &mut Context<Self>) {
        // Extracting and compressing start in other crates.
        if self.row(job.id()).is_none() && job.outcome().is_none() {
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
            let asked = row.status.questions;
            row.status = row.job.status();
            row.about = row.job.about();
            match row.status.phase {
                Phase::Running => row.left.update(row.status.active, row.status.remaining),
                _ => row.left.clear(),
            }
            if row.status.questions > asked {
                row.asked = false;
            }
            if row.status.phase.is_over() {
                row.outcome = row.job.outcome();
                row.finished = Some(now);
                if let Some(what) = row
                    .outcome
                    .as_ref()
                    .and_then(|outcome| text::what_was_done(&row.about, outcome, &self.words))
                {
                    row.what = what.into();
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
        let (job, window) = (row.job.clone(), row.window);
        let quick = now().saturating_duration_since(row.started) < SHOWS_AFTER;
        let outcome = row.outcome.clone().unwrap_or_default();
        let failed = outcome.problem_count > 0;
        let action = if failed {
            (outcome.problem_count > 1 || row.about.direction == Direction::Forward)
                .then_some(NoticeAction::Show)
        } else if row.about.direction == Direction::Undo {
            Some(NoticeAction::Redo)
        } else {
            job.can_undo().then_some(NoticeAction::Undo(id))
        };
        let text = text::notice(&row.about, &row.what, &outcome, &self.words);
        if let Some(text) = text {
            self.notice = Some(Notice {
                window,
                text: text.into(),
                action,
                failed,
                until: now() + NOTICE,
            });
        }
        // Nobody has seen it yet, and the line in the status bar says it all.
        if quick && !failed {
            self.rows.retain(|row| row.id() != id);
            self.engine.dismiss(id);
        }
        self.cut_was_pasted(id, &outcome);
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
            if row.status.questions > 0 {
                unknown.extend(row.about.to.clone());
                unknown.extend(row.about.first.clone());
            }
        }
        for at in unknown {
            if self.words.knows_disk(&at) {
                continue;
            }
            // Until the answer is there. It also keeps it from being asked twice.
            self.words.name_disk(&at, text::disk_of(&at));
            let places = self.services.places.clone();
            let place = at.clone();
            let name = cx.background_spawn(async move { disk_name(&*places, &place) });
            cx.spawn(async move |this, cx| {
                if let Some(name) = name.await {
                    this.update(cx, |operations, cx| {
                        operations.words.name_disk(&at, name);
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

/// "Projects (P:)". **Blocks.**
fn disk_name(places: &dyn bex_platform::Places, at: &Location) -> Option<String> {
    let path = at.local()?;
    let root = text::disk_of(at);
    let drive = places
        .drives()
        .into_iter()
        .find(|drive| text::disk_of(&Location::Local(drive.root.clone())) == root)?;
    let info = places.volume_info(path).ok();
    Some(drive.display_name(info.as_ref()))
}
