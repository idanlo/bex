//! Things that are done to files. Every one of them is a job of the operations engine; this is where the list starts
//! them, hears how they ended, and shows the result.
//!
//! What a running job looks like belongs to the operations flyout. Until [`set_operations_ui`] hands that over, a line in
//! the status bar and plain dialogs do.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::{
    Location, Name, NameRef,
    dir::{Change, Item, LoadState, Notice, Slot, Snapshot},
};
use bex_ops::{Direction, Job, JobKind, OnConflict, Outcome, Phase, ProblemKind, Request, Source};
use bex_platform::{FilesOnClipboard, OpenAs};
use bex_ui::{ActiveTheme as _, ControlExt as _, Meter, TypeExt as _, metrics};
use bex_workbench::{
    Dialog, StatusItem, StatusSide, TabItem as _, register_action, register_status_item,
    show_dialog,
};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Task, WeakEntity, Window, div, px,
};

use crate::{
    commands::{Redo, Undo},
    elsewhere,
    listing::{Check, Listing},
    objects::Counting,
    recents,
    search::by_folder,
    shared::{Shared, measure_drives},
    tab::FilesTab,
    words::{self, NoBin},
};

/// "Moved 12 items" stays this long.
const SAID: Duration = Duration::from_secs(8);
/// A job that is over sooner only shows its result.
const QUICK: Duration = Duration::from_millis(500);
/// How often a running job is asked how far it is.
const LOOK: Duration = Duration::from_millis(100);
/// Whoever presses Delete this soon after a selected item has changed under their hands may not have seen it yet.
const SEEN: Duration = Duration::from_secs(1);
/// More new names than this are read with the whole folder.
const FEW: usize = 200;

type Started = Rc<dyn Fn(&Job, &mut Window, &mut App)>;

/// What a tab does when its job is over.
pub(crate) enum Then {
    /// Selects what is there now.
    Select,
    /// Goes to a folder and selects what is new there.
    Reveal(Location),
    /// Selects the one new thing and starts editing its name.
    Edit,
    /// Selects what took the place of the items that are gone.
    AfterDelete(Arc<Snapshot>, Vec<Slot>),
    /// These items, as they were, got the name that was typed, or didn't.
    Renamed(Vec<Source>, Name),
    /// Files that were cut are where they were pasted.
    Pasted(FilesOnClipboard),
    /// Opens the copy that was made of something in S3.
    OpenCopy(OpenAs),
}

struct Followed {
    job: Job,
    tab: WeakEntity<FilesTab>,
    window: AnyWindowHandle,
    then: Then,
    since: Instant,
    /// See [`Expected::choices`].
    choices: usize,
}

/// The jobs the lists started.
pub(crate) struct Work {
    followed: Vec<Followed>,
    said: Option<Said>,
    /// Redraws the line about a running job.
    looking: Option<Task<()>>,
    started: Option<Started>,
    /// A dialog about a job is open.
    asking: bool,
}

struct Said {
    text: SharedString,
    undo: Option<Job>,
    _ends: Task<()>,
}

/// Says something in the status bar for a moment that is about no operation: "Tags saved."
pub fn say(text: SharedString, cx: &mut App) {
    let work = crate::shared::Shared::of(cx).work.clone();
    work.update(cx, |work, cx| work.tell(text, cx));
}

impl Work {
    pub fn new(engine: &bex_ops::Engine, cx: &mut Context<Self>) -> Self {
        let (changed, mut changes) = mpsc::unbounded();
        engine.on_change(move |job| _ = changed.unbounded_send(job.clone()));
        cx.spawn(async move |this, cx| {
            while let Some(job) = changes.next().await {
                if this.update(cx, |work, cx| work.changed(job, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            followed: Vec::new(),
            said: None,
            looking: None,
            started: None,
            asking: false,
        }
    }

    fn follow(&mut self, followed: Followed, cx: &mut Context<Self>) {
        self.said = None;
        self.followed.push(followed);
        self.look(QUICK, cx);
        cx.notify();
    }

    /// Redraws the line about running jobs as long as it can say something new by itself.
    fn look(&mut self, first: Duration, cx: &mut Context<Self>) {
        if self.looking.is_some() || !self.moves() {
            return;
        }
        self.looking = Some(cx.spawn(async move |this, cx| {
            let mut wait = first;
            loop {
                cx.background_executor().timer(wait).await;
                wait = LOOK;
                let goes_on = this.update(cx, |work, cx| {
                    cx.notify();
                    let goes_on = work.moves();
                    if !goes_on {
                        work.looking = None;
                    }
                    goes_on
                });
                if !goes_on.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    /// Whether the line changes without the engine saying anything. A job that is held, waits for another one or for an
    /// answer stays as it is, perhaps overnight, and the engine tells when it goes on. With controls of their own the
    /// jobs aren't in the line at all.
    fn moves(&self) -> bool {
        self.started.is_none()
            && self.followed.iter().any(|followed| {
                followed.since.elapsed() < QUICK
                    || matches!(
                        followed.job.status().phase,
                        Phase::Running | Phase::Stopping
                    )
            })
    }

    #[cfg(test)]
    pub fn is_looking(&self) -> bool {
        self.looking.is_some()
    }

    fn changed(&mut self, job: Job, cx: &mut Context<Self>) {
        // Whoever started it: there is more or less room now.
        if job.status().phase.is_over() {
            measure_drives(cx);
            if let Some(outcome) = job.outcome().filter(|outcome| outcome.items > 0) {
                for folder in recents::folders_of(job.about(), outcome) {
                    recents::worked_in(&folder, cx);
                }
            }
        }
        let Some(index) = self.followed.iter().position(|f| f.job.id() == job.id()) else {
            return;
        };
        match job.outcome() {
            Some(outcome) if job.status().phase.is_over() => {
                let followed = self.followed.swap_remove(index);
                self.over(followed, outcome, cx);
                self.ask_next(cx);
            }
            _ => {
                self.look(LOOK, cx);
                if self.started.is_none() {
                    cx.notify(); // the last look may have been before this
                }
                self.ask_next(cx);
            }
        }
    }

    fn over(&mut self, followed: Followed, outcome: Outcome, cx: &mut Context<Self>) {
        let Followed {
            job,
            tab,
            window,
            then,
            choices,
            ..
        } = followed;
        let about = job.about();
        if self.started.is_none() {
            if let Some(text) = words::done(&about, &outcome) {
                self.say(text, job.can_undo().then(|| job.clone()), cx);
            }
            // What was asked about has been answered. This is about what nobody could be asked.
            let tells = about.direction != Direction::Forward
                && outcome
                    .problems
                    .iter()
                    .any(|p| p.kind == ProblemKind::Changed);
            if tells || (outcome.problem_count > 0 && about.kind == JobKind::Extract) {
                let (title, text) = words::problems(&about, &outcome);
                let _ = window.update(cx, |_, window, cx| {
                    show_dialog(
                        Dialog::new("problems", title, "Close")
                            .message(text)
                            .without_cancel(),
                        window,
                        cx,
                    );
                });
            }
        }
        show_everywhere(&job, &outcome, &then, cx);
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                tab.update(cx, |tab, cx| {
                    tab.job_over(then, &outcome, choices, window, cx)
                })
                .ok();
            });
        });
    }

    fn say(&mut self, text: SharedString, undo: Option<Job>, cx: &mut Context<Self>) {
        let ends = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAID).await;
            this.update(cx, |work: &mut Self, cx| {
                work.said = None;
                cx.notify();
            })
            .ok();
        });
        self.said = Some(Said {
            text,
            undo,
            _ends: ends,
        });
        cx.notify();
    }

    /// Says something in the status bar for a while that is about no job.
    pub fn tell(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.say(text, None, cx);
    }

    /// Asks what a job can't decide, once it has done everything else. One dialog at a time.
    fn ask_next(&mut self, cx: &mut Context<Self>) {
        if self.asking || self.started.is_some() {
            return;
        }
        let waiting = self
            .followed
            .iter()
            .find(|followed| matches!(followed.job.status().phase, Phase::NeedsAnswer));
        let Some(followed) = waiting else {
            return;
        };
        let (job, window) = (followed.job.clone(), followed.window);
        self.asking = true;
        let work = cx.weak_entity();
        cx.defer(move |cx| {
            let answered = {
                let work = work.clone();
                move |cx: &mut App| {
                    work.update(cx, |work, cx| {
                        work.asking = false;
                        work.ask_next(cx);
                    })
                    .ok();
                }
            };
            let shown = window.update(cx, |_, window, cx| {
                crate::questions::ask(&job, answered, window, cx)
            });
            if !matches!(shown, Ok(true)) {
                work.update(cx, |work, _| work.asking = false).ok();
            }
        });
    }
}

/// Whether a job did everything that was asked. Only then is it known without the disk what became of each item: of what
/// was skipped, refused or stopped, an [`Outcome`] says only how much there was.
pub(crate) fn did_all(outcome: &Outcome) -> bool {
    !outcome.cancelled
        && outcome.problem_count == 0
        && outcome.skipped == 0
        && outcome.going.is_empty()
}

/// Tells every open folder what changed in it, so that the result shows at once and not when the disk reports it.
fn show_everywhere(job: &Job, outcome: &Outcome, then: &Then, cx: &mut App) {
    let complete = did_all(outcome);
    for tab in Shared::tabs(cx) {
        tab.read(cx).changed_in(&outcome.folders);
    }
    if complete
        && let Then::Renamed(items, _) = then
        && items.len() == outcome.results.len()
    {
        // Reading the folder again would move the row away.
        let renamed = renamed(items, &outcome.results);
        for tab in Shared::tabs(cx) {
            for listing in tab.read(cx).listings() {
                for (folder, changes) in &renamed {
                    listing.dir.apply_in(folder, changes.clone());
                }
            }
        }
        return;
    }
    let gone = if complete {
        gone(job, then)
    } else {
        Vec::new() // which of them are, the disk says
    };
    let tabs = Shared::tabs(cx);
    if job.about().direction == Direction::Undo {
        for tab in &tabs {
            tab.read(cx).find_again(&outcome.folders, cx);
        }
    }
    for listing in tabs.iter().flat_map(|tab| tab.read(cx).listings()) {
        let here = listing.location();
        if listing.tally.is_some() {
            for (folder, changes) in &gone {
                listing.dir.apply_in(folder, changes.clone());
            }
            continue;
        }
        if !outcome.folders.iter().any(|folder| folder.is_same(here)) {
            continue;
        }
        if listing.unwatched && !matches!(here, Location::Archive { .. }) {
            listing.dir.refresh();
            continue;
        }
        let new: Vec<Notice> = outcome
            .results
            .iter()
            .filter(|at| at.parent().is_some_and(|folder| folder.is_same(here)))
            .take(FEW)
            .filter_map(|at| Some(Notice::Added(at.file_name()?)))
            .collect();
        if !new.is_empty() {
            listing.dir.notice(new);
        }
        for (folder, changes) in &gone {
            listing.dir.apply_in(folder, changes.clone());
        }
    }
}

/// The new names of items that all have one, by folder. They come from the engine: it takes another one than was typed
/// where that is in use.
fn renamed(items: &[Source], results: &[Location]) -> Vec<(Location, Vec<Change>)> {
    by_folder(items.iter().zip(results).filter_map(|(item, now)| {
        let mut to = item.entry.clone()?;
        let from = std::mem::replace(&mut to.name, now.file_name()?);
        Some((item.at.parent()?, Change::Renamed { from, to }))
    }))
}

/// What a job that did everything took away, by folder.
fn gone(job: &Job, then: &Then) -> Vec<(Location, Vec<Change>)> {
    match then {
        Then::AfterDelete(before, slots) => by_folder(slots.iter().filter_map(|slot| {
            let item = before.item(*slot)?;
            let gone = Change::Removed(item.name.to_name(), None);
            Some((item.folder.clone(), gone))
        })),
        Then::Pasted(files) if job.about().kind == JobKind::Move => {
            by_folder(files.paths.iter().filter_map(|path| {
                let gone = Change::Removed(path.file_name()?.to_name(), None);
                Some((Location::Local(path.parent()?), gone))
            }))
        }
        _ => Vec::new(),
    }
}

/// New items that are to be selected as soon as the list has them.
pub(crate) struct Expected {
    names: Vec<Name>,
    /// One of the names that was not there the last time. Until it is, the others need not be looked for.
    missing: usize,
    edit: bool,
    /// How often the person had chosen something by then. If they chose since, theirs counts.
    choices: usize,
}

/// Items that are being deleted.
pub(crate) struct Leaving {
    before: Arc<Snapshot>,
    slots: Vec<Slot>,
    over: bool,
    choices: usize,
}

/// Delete was pressed on a list from memory. It waits until the list has been compared with the folder.
pub(crate) struct LateDelete {
    permanently: bool,
    /// The number of the list.
    listing: u64,
    /// What the person saw.
    seen: Arc<Snapshot>,
    slots: Vec<Slot>,
    choices: usize,
}

impl LateDelete {
    /// Whether exactly what was selected still is, and looks as it did.
    fn is_as_seen(&self, listing: &Listing) -> bool {
        let selection = &listing.selection;
        self.slots.len() == selection.len()
            && self.slots.iter().all(|slot| selection.contains(*slot))
            && looks_as_in(&self.seen, listing)
    }
}

/// Whether what is selected in a list looks as it did before.
pub(crate) fn looks_as_in(before: &Snapshot, listing: &Listing) -> bool {
    let look = |item: &Item| (item.kind, item.size, item.modified, item.id);
    let mut selected = listing.selection.selected_rows(&listing.snapshot);
    selected.all(|is| {
        let was = before.item(is.slot);
        was.is_some_and(|was| was.name == is.name && look(&was) == look(&is))
    })
}

/// The rows that have these names, from the top down. Otherwise which of the names is not there; asked again, that one
/// is looked for first.
///
/// The folder is walked once, however many names there are: an archive can bring tens of thousands.
pub(crate) fn rows_of(
    snapshot: &Snapshot,
    names: &[Name],
    missing: usize,
) -> Result<Vec<usize>, usize> {
    if names.len() <= 2 {
        let rows = names.iter().enumerate().map(|(index, name)| {
            let row = snapshot.find(name.as_ref());
            row.ok_or(index)
        });
        let mut rows = rows.collect::<Result<Vec<usize>, usize>>()?;
        rows.sort_unstable();
        rows.dedup();
        return Ok(rows);
    }
    if names.len() > snapshot.len() {
        return Err(missing);
    }
    if let Some(name) = names.get(missing)
        && snapshot.find(name.as_ref()).is_none()
    {
        return Err(missing);
    }
    let mut wanted: HashMap<&[u8], usize> = names
        .iter()
        .enumerate()
        .map(|(index, name)| (name.as_bytes(), index))
        .collect();
    let mut rows = Vec::with_capacity(names.len());
    for (row, item) in snapshot.rows(0..snapshot.len()).enumerate() {
        if wanted.remove(item.name.as_bytes()).is_some() {
            rows.push(row);
        }
    }
    if !wanted.is_empty() {
        // What was there before keeps its own spelling when something is put over it.
        let lower = |name: NameRef<'_>| name.display().to_lowercase();
        let mut others: HashMap<String, usize> = wanted
            .into_values()
            .map(|index| (lower(names[index].as_ref()), index))
            .collect();
        for (row, item) in snapshot.rows(0..snapshot.len()).enumerate() {
            if others.remove(&lower(item.name)).is_some() {
                rows.push(row);
            }
        }
        if let Some(&index) = others.values().max() {
            return Err(index);
        }
        rows.sort_unstable();
        rows.dedup();
    }
    Ok(rows)
}

/// Whether one of these items is still in the list.
pub(crate) fn shows_any(snapshot: &Snapshot, slots: &[Slot]) -> bool {
    let slots: HashSet<Slot> = slots.iter().copied().collect();
    snapshot.slots().iter().any(|slot| slots.contains(slot))
}

impl FilesTab {
    /// Starts something and follows it until it is over.
    pub(crate) fn start(
        &mut self,
        request: Request,
        then: Then,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let job = Shared::of(cx).services.ops.start(request);
        self.follow(job, then, window, cx);
    }

    pub(crate) fn follow(
        &mut self,
        job: Job,
        then: Then,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Then::AfterDelete(before, slots) = &then {
            self.leaving = Some(Leaving {
                before: before.clone(),
                slots: slots.clone(),
                over: false,
                choices: self.choices,
            });
        }
        let work = Shared::of(cx).work.clone();
        let followed = Followed {
            job: job.clone(),
            tab: cx.weak_entity(),
            window: window.window_handle(),
            then,
            since: Instant::now(),
            choices: self.choices,
        };
        work.update(cx, |work, cx| work.follow(followed, cx));
        let started = work.read(cx).started.clone();
        if let Some(started) = started {
            window.defer(cx, move |window, cx| started(&job, window, cx));
        }
    }

    fn job_over(
        &mut self,
        then: Then,
        outcome: &Outcome,
        choices: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match then {
            Then::Select => self.expect(&outcome.results, false, choices, cx),
            Then::Reveal(folder) => {
                if outcome.items > 0 || !outcome.results.is_empty() {
                    let first = outcome.results.first().and_then(Location::file_name);
                    self.go(folder, first, cx);
                }
            }
            Then::Edit => self.expect(&outcome.results, true, choices, cx),
            Then::Pasted(files) => {
                self.expect(&outcome.results, false, choices, cx);
                if files.intent == bex_platform::FileIntent::Cut && outcome.items > 0 {
                    let clipboard = Shared::of(cx).services.platform.clipboard.clone();
                    clipboard.files_were_moved(files, Box::new(|_| {}));
                }
            }
            Then::AfterDelete(..) => {
                if let Some(leaving) = &mut self.leaving {
                    leaving.over = true;
                }
                self.items_left(cx);
                // Nobody watches all the folders that results are in.
                if !did_all(outcome) && self.results.is_some() {
                    self.search_again(true, cx);
                }
            }
            Then::OpenCopy(how) => {
                if let [file] = &outcome.results[..] {
                    self.open_copy(file.clone(), how, cx);
                }
            }
            Then::Renamed(items, name) => self.rename_over(&items, &name, outcome, window, cx),
        }
        cx.emit(bex_workbench::TabEvent::Commands); // what can be undone is something else now
    }

    fn expect(&mut self, results: &[Location], edit: bool, choices: usize, cx: &mut Context<Self>) {
        let here = self.place();
        let names: Vec<Name> = results
            .iter()
            .filter(|at| at.parent().is_some_and(|folder| folder.is_same(here)))
            .filter_map(Location::file_name)
            .collect();
        if names.is_empty() {
            return;
        }
        self.expected = Some(Expected {
            missing: names.len() - 1, // most often the last one to arrive
            names,
            edit,
            choices,
        });
        self.items_arrived(cx);
    }

    /// Selects what a job made, once all of it is in the list.
    pub(crate) fn items_arrived(&mut self, cx: &mut Context<Self>) {
        let Some(expected) = &self.expected else {
            return;
        };
        if expected.choices != self.choices {
            self.expected = None;
            return;
        }
        let Some(listing) = self.ready() else {
            return;
        };
        let rows = match rows_of(&listing.snapshot, &expected.names, expected.missing) {
            Ok(rows) => rows,
            Err(missing) => {
                if let Some(expected) = &mut self.expected {
                    expected.missing = missing;
                }
                return; // not yet
            }
        };
        // The preview shows one selected row, and has none for something new yet.
        let behind = self.behind.is_some();
        let edit = expected.edit && !behind;
        self.expected = None;
        let Some(&first) = rows.first() else {
            return;
        };
        let rows = if behind { vec![first] } else { rows };
        self.change_selection(cx, |selection, snapshot| {
            selection.select(snapshot, first);
            for &row in &rows[1..] {
                selection.set_rows(snapshot, row..row + 1, true);
            }
        });
        self.show_row(first);
        if edit {
            self.in_window(cx, |tab, window, cx| tab.start_rename(window, cx));
        }
    }

    /// Selects what took the place of deleted items, once they are gone from the list.
    pub(crate) fn items_left(&mut self, cx: &mut Context<Self>) {
        let Some(leaving) = &self.leaving else {
            return;
        };
        if leaving.choices != self.choices {
            self.leaving = None;
            return;
        }
        let Some(listing) = self.ready() else {
            return;
        };
        let snapshot = &listing.snapshot;
        let still_there = shows_any(snapshot, &leaving.slots);
        if still_there && !leaving.over {
            return;
        }
        let row = snapshot.after_delete(&leaving.before, &leaving.slots);
        if row.is_none() && still_there {
            return; // the list hasn't heard yet
        }
        self.leaving = None;
        if let Some(row) = row {
            self.change_selection(cx, |selection, snapshot| selection.select(snapshot, row));
            self.show_row(row);
        }
    }

    /// Runs something that needs the window, right after this.
    pub(crate) fn in_window(
        &self,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let (window, tab) = (self.window, cx.weak_entity());
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                tab.update(cx, |tab, cx| run(tab, window, cx)).ok();
            });
        });
    }

    /// The selected items of the folder, as the engine wants them.
    pub(crate) fn sources(&self, cx: &App) -> Vec<Source> {
        self.selection(cx)
            .items()
            .into_iter()
            .map(|item| Source::new(item.location, item.entry))
            .collect()
    }

    /// The folder on the screen, if things can be put in it. Results are not a folder.
    pub(crate) fn writable(&self) -> Option<&Location> {
        self.changeable().filter(|_| self.results.is_none())
    }

    /// The open folder, if the items on the screen can be changed.
    pub(crate) fn changeable(&self) -> Option<&Location> {
        let listing = self.ready()?;
        let there = !matches!(listing.snapshot.state(), LoadState::Failed(_));
        let at = listing.location();
        // The rows of a server are its shares. Deleting one would delete everything in it.
        let takes = match at {
            Location::Local(path) => !path.is_server(),
            at => elsewhere::takes_files(at),
        };
        (there && takes).then_some(at)
    }

    pub(crate) fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.writable().cloned() else {
            return;
        };
        let request =
            Request::new_folder(folder, Name::from("New folder")).on_conflict(OnConflict::KeepBoth);
        self.start(request, Then::Edit, window, cx);
    }

    /// Delete, or Shift+Delete.
    pub(crate) fn delete(
        &mut self,
        permanently: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_compared(cx)
            && let Some(listing) = self.ready()
        {
            // Another file can have the name by now.
            let seen = listing.snapshot.clone();
            let selected = listing.selection.selected_rows(&seen);
            let slots: Vec<Slot> = selected.map(|item| item.slot).collect();
            self.late_delete = (!slots.is_empty()).then_some(LateDelete {
                permanently,
                listing: listing.number,
                slots,
                seen,
                choices: self.choices,
            });
            return;
        }
        let now = cx.background_executor().now();
        let just_now = |at: Instant| now.saturating_duration_since(at) < SEEN;
        let asks = self.looks_new.is_some_and(just_now);
        self.ask_and_delete(permanently, asks, window, cx);
    }

    /// Goes on with a Delete that waited for the list.
    pub(crate) fn delete_compared(&mut self, cx: &mut Context<Self>) {
        let Some(late) = &self.late_delete else {
            return;
        };
        let here = |listing: &&Listing| listing.number == late.listing;
        let listing = self.listing.as_ref().filter(here);
        let Some(listing) = listing.filter(|_| late.choices == self.choices) else {
            self.late_delete = None;
            return;
        };
        if listing.check == Check::Running {
            return;
        }
        let (permanently, as_seen) = (late.permanently, late.is_as_seen(listing));
        self.late_delete = None;
        self.in_window(cx, move |tab, window, cx| {
            tab.ask_and_delete(permanently, !as_seen, window, cx);
        });
    }

    /// `asks`: also where Settings say that the Recycle Bin needs no question.
    fn ask_and_delete(
        &mut self,
        permanently: bool,
        asks: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.folder().filter(|_| self.changeable().is_some()) else {
            return;
        };
        let no_bin = crate::network::no_bin(folder);
        // Shift+Delete has said it already.
        let why = no_bin.filter(|why| !permanently || *why == NoBin::S3);
        let permanently = permanently || no_bin.is_some();
        let items = self.sources(cx);
        let Some(first) = items.first().and_then(|item| item.entry.clone()) else {
            return;
        };
        let asks = asks || Shared::of(cx).services.settings.get().confirm_recycle;
        if !permanently && !asks {
            return self.delete_now(items, false, window, cx);
        }
        let format = Shared::of(cx).services.platform.format.clone();
        let size = items
            .iter()
            .map(|item| match &item.entry {
                Some(entry) if !entry.kind.is_container() => Some(entry.size),
                _ => None, // counting a folder would take a while
            })
            .sum::<Option<u64>>()
            .map(|size| format.size(size));
        let items_count = items.len();
        let counts = size.is_none();
        let (mut title, button) =
            words::delete_question(&first, items_count, size.clone(), permanently);
        let mut counting = None;
        if let Location::S3 { bucket, .. } = folder.location() {
            title = words::delete_objects_question(&first, items_count, size, bucket, &*format);
            let backends = Shared::of(cx).services.backends.clone();
            let items = items.clone();
            counting = counts.then(|| {
                cx.new(|cx| Counting::new(backends, items, format, words::deletes_objects, cx))
            });
        }
        let tab = cx.weak_entity();
        let mut dialog = Dialog::new("delete", title, button)
            .for_tab(cx.entity_id())
            .on_answer(move |answer, window, cx| {
                if answer == bex_workbench::DialogAnswer::Primary {
                    tab.update(cx, |tab, cx| tab.delete_now(items, permanently, window, cx))
                        .ok();
                }
            });
        if permanently {
            let message = words::cannot_undo_delete(why, items_count);
            dialog = dialog.message(message).start_on_cancel();
        }
        if let Some(counting) = counting {
            dialog = dialog.content(counting);
        }
        show_dialog(dialog, window, cx);
    }

    pub(crate) fn delete_now(
        &mut self,
        items: Vec<Source>,
        permanently: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(listing) = self.ready() else {
            return;
        };
        let snapshot = listing.snapshot.clone();
        let slots = listing
            .selection
            .selected_rows(&snapshot)
            .map(|item| item.slot)
            .collect();
        let request = if permanently {
            Request::delete(items)
        } else {
            Request::recycle(items)
        };
        self.start(request, Then::AfterDelete(snapshot, slots), window, cx);
    }

    /// Ctrl+Z and Ctrl+Y.
    pub(crate) fn undo(&mut self, redo: bool, window: &mut Window, cx: &mut Context<Self>) {
        let engine = &Shared::of(cx).services.ops;
        let job = if redo { engine.redo() } else { engine.undo() };
        if let Some(job) = job {
            self.follow(job, Then::Select, window, cx);
        }
    }
}

/// Hands running operations over to their own controls: their progress, their questions, and what they say at the end.
/// `started` is called for each job that a list starts, in its window. The controls hear of everything after that from
/// `bex_ops::Engine::on_change`.
pub fn set_operations_ui(started: impl Fn(&Job, &mut Window, &mut App) + 'static, cx: &mut App) {
    let work = Shared::of(cx).work.clone();
    work.update(cx, |work, cx| {
        work.started = Some(Rc::new(started));
        cx.notify();
    });
}

pub(crate) fn register(cx: &mut App) {
    // Undo is for the whole program. In a list the tab does it, and selects what came back.
    register_action(
        |_: &Undo, _, _, cx| _ = Shared::of(cx).services.ops.undo(),
        cx,
    );
    register_action(
        |_: &Redo, _, _, cx| _ = Shared::of(cx).services.ops.redo(),
        cx,
    );
    register_status_item(
        StatusItem {
            side: StatusSide::Left,
            order: 0,
            create: Rc::new(|_, _, cx: &mut App| {
                let work = Shared::of(cx).work.clone();
                cx.new(|cx| WorkStatus::new(work, cx)).into()
            }),
        },
        cx,
    );
}

/// A button the height of the status bar: a word to press.
fn link(
    id: &'static str,
    text: &'static str,
    cx: &App,
    press: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    div()
        .control(id, Role::Button, text)
        .px(metrics::SPACE_XS)
        .rounded(metrics::CONTROL_CORNER_RADIUS)
        .text_color(colors.accent_text_fill_color_primary)
        .hover(|style| style.bg(colors.subtle_fill_color_secondary))
        .on_click(move |_, window, cx| press(window, cx))
        .child(text)
}

/// The line in the status bar: what is running, or what was done.
struct WorkStatus {
    work: Entity<Work>,
}

impl WorkStatus {
    fn new(work: Entity<Work>, cx: &mut Context<Self>) -> Self {
        cx.observe(&work, |_, _, cx| cx.notify()).detach();
        Self { work }
    }
}

impl Render for WorkStatus {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let work = self.work.read(cx);
        let line = div()
            .flex()
            .items_center()
            .gap(metrics::SPACE_S)
            .type_list(&theme.fonts)
            .text_color(theme.colors.text_fill_color_secondary);
        if work.started.is_some() && work.said.is_none() {
            return line;
        }
        let running = work
            .followed
            .iter()
            .find(|followed| followed.since.elapsed() >= QUICK);
        if let Some(followed) = running {
            let (job, status) = (followed.job.clone(), followed.job.status());
            let text = words::running(&job.about(), &status);
            return line
                .child(
                    div()
                        .control("status.operations", Role::Label, text.clone())
                        .child(bex_ui::name_from_left(text)),
                )
                .children(
                    status
                        .fraction
                        .map(|fraction| div().w(px(96.)).child(Meter::new(fraction))),
                )
                .child(link(
                    "operations.item:0.cancel",
                    "Cancel",
                    cx,
                    move |_, _| {
                        job.cancel();
                    },
                ));
        }
        let Some(said) = &work.said else {
            return line;
        };
        let undo = said.undo.clone().map(|job| {
            let work = self.work.clone();
            link("operations.item:0.undo", "Undo", cx, move |window, cx| {
                let undone = Shared::of(cx).services.ops.undo_job(job.id());
                work.update(cx, |work, cx| {
                    work.said = None;
                    cx.notify();
                });
                let tab = bex_workbench::Workbench::of(window, cx).and_then(|workbench| {
                    let scope = workbench.read(cx).command_scope(window, cx);
                    scope.tab_as::<FilesTab>()
                });
                if let (Some(undone), Some(tab)) = (undone, tab) {
                    tab.update(cx, |tab, cx| tab.follow(undone, Then::Select, window, cx));
                }
            })
        });
        line.child(
            div()
                .control("status.result", Role::Label, said.text.clone())
                .child(bex_ui::name_from_left(said.text.clone())),
        )
        .children(undo)
    }
}
