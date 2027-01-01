//! The state of a session, all of it on the main thread.

use std::{
    collections::VecDeque,
    ops::Range,
    rc::Rc,
    sync::{Arc, OnceLock, atomic::AtomicBool},
    time::Instant,
};

use bex_core::{Attrs, Location};
use bex_platform::ThumbnailRequest;
use crossbeam_channel::{Receiver, unbounded};

use super::{
    Card, Counters, Env, Item, Picture, Preview, Rules, State, View,
    alarm::Alarm,
    load::{self, Depth, Doc, Event, Options, Out, Task, Tools, Want},
    pool::{Health, Job, Lane, Pool},
    shown::{Cover, Drawn, Kept, Slot, Store, Thumbs},
};
use crate::{
    api::{Bitmap, Cancel, Cost, Fact, Fail, FileKind, Key, Reach, Tier},
    audio::cover_side,
    model::{CardAction, CardReason, InfoCard, Sheet, Unreadable},
    source,
};

/// The item on screen, or the one before it.
struct Current<P> {
    task: Arc<Task>,
    /// What there is to show, and whether it is final.
    preview: Option<Preview<P>>,
    /// The tier that it came from. `None` for what was kept from before a reload.
    tier: Option<Tier>,
    facts: Vec<Fact>,
    /// `preview` and `facts` are still those of the file before it changed.
    old_preview: bool,
    old_facts: bool,
    stage: Stage,
    /// When it was selected.
    since: Instant,
    /// When its loading began, and when it ended.
    begun: Instant,
    ended: Option<Instant>,
    /// When it was no longer the one to show.
    left: Option<Instant>,
    /// When its picture came, if that was after it was no longer the one to show.
    came: Option<Instant>,
    /// Loaded by the worker that loads ahead.
    by_ahead: bool,
    /// Decoded once more for another size: `preview` is the one from before.
    again: bool,
    /// Whether the full tier needn't wait for a rest.
    at_once: bool,
    /// Loaded without an error, so worth keeping.
    good: bool,
    poster_asked: bool,
    /// When a worker of the foreground begins as well, if the one that loads ahead isn't done with it by then.
    race_at: Option<Instant>,
    /// The load that began ahead, while `task` tries to be faster.
    rival: Option<Arc<Task>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    /// A worker opens the file and does what is quick.
    Opening,
    /// The full tier begins then.
    Due(Instant),
    Running,
    Done,
}

/// The shown file has changed.
struct Reload {
    /// With what the listing says now.
    item: Item,
    /// When the first change came that is not shown yet.
    first: Instant,
    last: Instant,
}

struct Viewing {
    ticket: u64,
    want: Want,
    cancel: Cancel,
    since: Instant,
}

/// The previews of one window. See the [module](super).
pub struct Session<P> {
    env: Env,
    tools: Tools,
    events: Receiver<Event>,
    convert: Rc<dyn Fn(Bitmap) -> P>,
    workers: Pool,
    ahead_worker: Pool,
    alarm: Alarm,

    px: (u16, u16),
    dark: bool,
    cover: u16,
    current: Option<Current<P>>,
    previous: Option<Current<P>>,
    /// Pictures that came too late to be shown, until the facts about them are there too. Then they are kept.
    late: Vec<Current<P>>,
    /// Photos that were left while they were being decoded, and may finish. At most one for each kind of worker, so
    /// that there is always one for the item that is selected. None of them has anything to show yet.
    passed: Vec<Current<P>>,
    /// Items to load ahead, the nearest first, each with whether it is that.
    near: VecDeque<(Item, bool)>,
    ahead: Option<Current<P>>,
    ahead_due: Option<Instant>,
    resize_due: Option<Instant>,
    reload: Option<Reload>,
    idle_due: Option<Instant>,
    grammars_due: Option<Instant>,

    viewing: Option<Viewing>,
    /// The last one that ended, and how often it was asked for since. Stops a view from asking for ever.
    viewed: Option<(Want, bool, u32)>,
    /// Reading the lines on the screen took long, so the file is not loaded again before this.
    reload_after: Option<Instant>,
    visible: Range<usize>,

    store: Store<P>,
    thumbs: Thumbs<P>,
    dropped: Vec<P>,
    numbers: u64,
    counters: Counters,
}

impl<P: Clone> Session<P> {
    /// A session that shows nothing. No thread starts before the first [`show`](Self::show).
    ///
    /// `convert` makes the UI's picture from pixels. It runs on the main thread, in [`poll`](Self::poll).
    pub fn new(
        env: Env,
        notify: impl Fn() + Send + Sync + 'static,
        convert: impl Fn(Bitmap) -> P + 'static,
    ) -> Self {
        let (sender, events) = unbounded();
        let out = Out {
            events: sender,
            waiting: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(notify),
        };
        let idle = env.rules.idle;
        let ring = out.clone();
        Self {
            tools: Tools {
                backends: env.backends.clone(),
                blocks: env.blocks.clone(),
                providers: env.providers.clone(),
                out,
            },
            env,
            events,
            convert: Rc::new(convert),
            workers: Pool::new("bex-preview", 2, false, idle),
            ahead_worker: Pool::new("bex-prefetch", 1, true, idle),
            alarm: Alarm::new(move || ring.wake()),
            px: (800, 800),
            dark: false,
            cover: 360,
            current: None,
            previous: None,
            late: Vec::new(),
            passed: Vec::new(),
            near: VecDeque::new(),
            ahead: None,
            ahead_due: None,
            resize_due: None,
            reload: None,
            idle_due: None,
            grammars_due: None,
            viewing: None,
            reload_after: None,
            viewed: None,
            visible: 0..1,
            store: Store::default(),
            thumbs: Thumbs::default(),
            dropped: Vec::new(),
            numbers: 0,
            counters: Counters::default(),
        }
    }

    /// Shows an item, and loads `near` ahead when the selection rests: best in the order of [`nearby`](super::nearby).
    ///
    /// The same item again is no change, unless its size or time are different: then it is loaded anew, and what is
    /// shown stays until that is done.
    pub fn show(&mut self, item: Item, near: Vec<Item>) {
        self.show_at(Instant::now(), item, near);
        self.arm();
    }

    /// Shows nothing: the selection is empty, or the pane is closed. Stops all work and closes all files.
    pub fn clear(&mut self) {
        let now = Instant::now();
        self.leave(now);
        self.retire_previous();
        self.near.clear();
        self.ahead_due = None;
        self.cancel_ahead();
        self.give_up_passed(|_| true);
        self.forget_late();
        for kept in self.store.close_documents(0) {
            self.let_go(kept);
        }
        self.idle_due = Some(now + self.env.rules.idle);
        self.arm();
    }

    /// Bex itself has just written the file of this item. If it is the current one it is loaded again at once, without the
    /// rest that a file gets which somebody else may still be writing. Until then [`View::is_old`] is set.
    pub fn written(&mut self, item: Item) {
        let current = self.current.as_ref();
        if current.is_some_and(|current| current.task.item.location == item.location) {
            self.reload = None;
            self.begin_again(Instant::now(), item);
            self.arm();
        }
    }

    /// Takes in what the workers have done and does what is due. Returns whether [`view`](Self::view) has changed.
    pub fn poll(&mut self) -> bool {
        let changed = self.poll_at(Instant::now());
        self.arm();
        changed
    }

    fn poll_at(&mut self, now: Instant) -> bool {
        self.tools.out.looked();
        let mut changed = false;
        while let Ok(event) = self.events.try_recv() {
            changed |= self.take_in(event, now);
            if crate::text::has_grammars() {
                self.grammars_due = Some(now + self.env.rules.idle_grammars);
            }
        }
        self.tick(now) || changed
    }

    /// What to draw now.
    pub fn view(&self) -> View<'_, P> {
        self.view_at(Instant::now())
    }

    /// The box to fit pictures into, in device pixels. With `now`, a picture is decoded again at once instead of after
    /// the size has rested: for a preview that opens in another size.
    ///
    /// To zoom in, ask for more. Pictures are never enlarged, so any box that is large enough gives the picture as it
    /// is.
    pub fn set_size(&mut self, px: (u16, u16), now: bool) {
        if px == self.px {
            return;
        }
        self.px = px;
        let wait = if now {
            Default::default()
        } else {
            self.env.rules.resize_rest
        };
        self.resize_due = Some(Instant::now() + wait);
        self.arm();
    }

    /// Says how large a cover is shown at most, in device pixels. It is decoded once, for the smaller of this and its box.
    pub fn set_cover(&mut self, side: u16) {
        if self.cover != side {
            self.cover = side;
            self.resize_due = Some(Instant::now());
            self.arm();
        }
    }

    /// Gives memory back, as after a while without a preview: the window was minimized.
    pub fn trim(&mut self) {
        self.idle_due = Some(Instant::now());
        self.arm();
    }

    /// Whether the theme is dark, for what is drawn on the theme's background: drawings and font samples.
    pub fn set_dark(&mut self, dark: bool) {
        if dark != self.dark {
            self.dark = dark;
            self.resize_due = Some(Instant::now());
            let themed = self.store.take_all(|_, kept| is_themed(&kept.task));
            for kept in themed {
                self.let_go(kept);
            }
            self.arm();
        }
    }

    /// Changes the rules: a limit in the settings, loading ahead while Windows saves energy.
    pub fn set_rules(&mut self, rules: Rules) {
        self.env.rules = rules;
        if !self.env.rules.prefetch {
            self.near.clear();
            self.cancel_ahead();
        }
        self.arm();
    }

    /// The rules in use, to change some of them.
    pub fn rules(&self) -> &Rules {
        &self.env.rules
    }

    /// Does what a card offers.
    ///
    /// [`EnterPassword`](CardAction::EnterPassword) needs the password: see [`unlock`](Self::unlock).
    /// [`UseWindowsPreview`](CardAction::UseWindowsPreview) is the UI's.
    pub fn act(&mut self, action: CardAction) {
        let Some(current) = &self.current else { return };
        let mut options = current.task.options.clone();
        match action {
            CardAction::ShowAsText => options.show_as = Some(FileKind::AsText),
            CardAction::ShowAsHex => options.show_as = Some(FileKind::AsHex),
            CardAction::LoadAnyway => options.asked = true,
            _ => return,
        }
        self.restart(options);
    }

    /// Tries again with a password, after a card with [`CardReason::NeedsPassword`].
    pub fn unlock(&mut self, password: &str) {
        if let Some(current) = &self.current {
            let mut options = current.task.options.clone();
            options.password = Some(password.into());
            self.restart(options);
        }
    }

    /// Shows the text in another of [`ENCODINGS`](crate::model::ENCODINGS). Quick.
    pub fn set_encoding(&mut self, encoding: &str) {
        if let Some(current) = &mut self.current
            && let Some(Preview::Text(doc)) = &current.preview
            && let Some(other) = doc.reopen_as(encoding)
        {
            // What is still being counted or coloured belongs to the old one.
            current.cancel();
            (current.stage, current.good) = (Stage::Done, false);
            let old = current.preview.replace(Preview::Text(other));
            self.drop_elsewhere(old);
            self.stop_viewing();
        }
    }

    /// These lines are visible. Loads the ones that are missing.
    pub fn show_lines(&mut self, lines: Range<u64>) {
        let doc = match self.shown() {
            Some(Preview::Text(doc)) => doc,
            // Its source, where there is no browser.
            Some(Preview::Web(page)) => &page.source,
            _ => return,
        };
        if doc.wants(lines.clone()) {
            let doc = Doc::Text(doc.clone());
            self.want(Want::Lines(lines), doc);
        } else if (self.viewing.as_ref()).is_some_and(|v| !v.want.overlaps(&Want::Lines(lines))) {
            // Somebody has scrolled back. What lies far away in a huge file is not looked for any longer.
            self.stop_viewing();
        }
    }

    /// Whether a part of the current document is being read because a view has asked for it. There is an answer in any case:
    /// then the view has changed.
    pub fn is_fetching(&self) -> bool {
        self.viewing.is_some()
    }

    /// These rows of a sheet are visible. Loads them if they are missing, and finds out how many there are.
    pub fn show_rows(&mut self, sheet: usize, rows: Range<u64>) {
        self.look_at_rows(sheet, rows, false);
    }

    /// These rows are visible, and somebody wants to see the last one of the sheet: finds it also where `show_rows` would
    /// only read the next few. `false` if it is not looked for, because that would read a whole file from a server.
    pub fn show_last_row(&mut self, sheet: usize, rows: Range<u64>) -> bool {
        let source = self.current.as_ref().and_then(|c| c.task.opened.get());
        let near = source.is_some_and(|opened| opened.source.reach() != Reach::Remote);
        self.look_at_rows(sheet, rows, near);
        near
    }

    fn look_at_rows(&mut self, sheet: usize, rows: Range<u64>, to_end: bool) {
        /// No sheet has so many rows.
        const LAST: u64 = 1 << 40;
        let Some(Preview::Table(doc)) = self.shown() else {
            return;
        };
        let sheets = doc.sheets();
        let Some(Sheet {
            rows: known,
            complete,
            ..
        }) = sheets.get(sheet).cloned()
        else {
            return;
        };
        let there = rows.start..rows.end.min(known);
        let want = if !there.is_empty() && doc.rows(sheet, there.clone()).is_none() {
            Want::Rows(sheet, there)
        } else if complete {
            return;
        } else if known > 0 && self.can_read_all() {
            Want::End(sheet)
        } else if known > 0 && to_end {
            Want::Rows(sheet, LAST..LAST + 1)
        } else if rows.end >= known {
            // The first rows of a sheet that nobody has looked at. Where not all is read at once, the next ones when the
            // last one is on the screen.
            Want::Rows(sheet, known..known + 1)
        } else {
            return;
        };
        let doc = Doc::Table(doc.clone());
        self.want(want, doc);
    }

    /// Whether all rows of the current table can be read because somebody looks at the first ones. From a server that
    /// may be the whole file, and out of an archive all of a large one in memory.
    fn can_read_all(&self) -> bool {
        self.current.as_ref().is_some_and(|current| {
            let source = current.task.opened.get().map(|opened| &opened.source);
            // Until then the job that opened the file is at it.
            current.stage == Stage::Done
                && source.is_some_and(|source| {
                    source.reach() != Reach::Remote && source.may_be_read_whole()
                })
        })
    }

    /// These pages are visible, and fit into `px` device pixels. Draws the ones that are missing or were drawn for
    /// another size, then the next one and the one before.
    pub fn show_pages(&mut self, pages: Range<usize>, px: (u16, u16)) {
        self.visible = pages.clone();
        let Some(Preview::Pages(shown)) = self.shown() else {
            return;
        };
        // The document from before a reload, while the new one is on its way. What was drawn stays. A page that comes, or
        // fails, only now would count as one of the new document.
        if self.current.as_ref().is_some_and(|c| c.tier.is_none()) {
            return;
        }
        let count = shown.doc.page_count();
        let around = [Some(pages.end), pages.start.checked_sub(1)];
        // Whoever opens a document draws its first page without being asked. But the worker that loads ahead gets hardly
        // any time on a busy PC, so what somebody looks at isn't left to it.
        let is_coming =
            |c: &Current<P>| c.stage == Stage::Running && c.task.key.px == px && !c.by_ahead;
        let first = self.current.as_ref().is_some_and(is_coming);
        let missing = |page: &usize| {
            let there = shown.drawn.get(page).is_some_and(|d| d.px == px) || first && *page == 0;
            *page < count && !there && !shown.failed.contains(page)
        };
        let wanted = pages.clone().chain(around.into_iter().flatten());
        let wanted: Vec<usize> = wanted.filter(missing).take(20).collect();
        let doc = Doc::Pages(shown.doc.clone());
        if !wanted.is_empty() {
            self.want(Want::Pages(wanted, px), doc);
        } else if self.viewing.is_none() {
            let rough =
                |page: &usize| shown.drawn.contains_key(page) && !shown.finished.contains(page);
            let rough: Vec<usize> = pages.filter(rough).collect();
            if !rough.is_empty() {
                self.want(Want::Better(rough, px), doc);
            }
        }
    }

    /// Pictures that are no longer used, for the UI to free on the graphics card.
    pub fn take_dropped(&mut self) -> Vec<P> {
        std::mem::take(&mut self.dropped)
    }

    /// What was done so far.
    pub fn counters(&self) -> Counters {
        let (jobs, ahead) = (self.workers.counts(), self.ahead_worker.counts());
        Counters {
            started: jobs.started,
            cancelled: jobs.cancelled,
            replaced: jobs.replaced,
            most_waiting: jobs.most_waiting,
            ahead: ahead.started,
            given_up: jobs.given_up + ahead.given_up,
            ..self.counters
        }
    }

    /// Bytes of finished previews that are kept for later.
    pub fn stored_bytes(&self) -> usize {
        self.store.bytes()
    }

    /// Whether nothing is loading, nothing is due soon and [`poll`](Self::poll) has nothing to take in.
    pub fn is_settled(&self) -> bool {
        let done = self.current.as_ref().is_none_or(|c| c.stage == Stage::Done);
        done && self.ahead_due.is_none()
            && self.resize_due.is_none()
            && self.reload.is_none()
            && self.ahead.is_none()
            && self.viewing.is_none()
            && self.workers.is_idle()
            && self.ahead_worker.is_idle()
            && self.events.is_empty()
    }

    // --- What happens inside, with the time as an argument so that tests can set it. ---

    fn show_at(&mut self, now: Instant, item: Item, near: Vec<Item>) {
        let rules = &self.env.rules;
        self.idle_due = Some(now + rules.idle);
        let id = source::identity(&item.location, &item.entry);
        if let Some(current) = &self.current
            && current.task.item.location == item.location
        {
            if current.task.key.id == id {
                if !is_outdated(&current.task) {
                    self.reload = None;
                }
            } else if let Some(reload) = &mut self.reload {
                if source::identity(&reload.item.location, &reload.item.entry) != id {
                    (reload.item, reload.last) = (item, now);
                }
            } else {
                self.reload = Some(Reload {
                    item,
                    first: now,
                    last: now,
                });
            }
            self.set_near(near);
            return;
        }
        let at_once = self
            .current
            .as_ref()
            .is_none_or(|last| now.duration_since(last.since) >= rules.at_once_after);
        self.counters.shown += 1;
        self.ahead_due = Some(now + rules.prefetch_rest);
        self.set_near(near);
        if !at_once {
            // A key is held. The next item comes before it could be loaded, and the one after that doesn't.
            self.ahead_due = None;
            if self.near.len() > 1 {
                self.near.swap(0, 1);
            }
        }
        self.leave(now);

        self.store.forget_older(&id, &mut self.dropped);
        let slot = Slot { id, show_as: None };
        let is_it = |c: &Current<P>| c.stage == Stage::Done && c.good && c.slot() == slot;
        if self.previous.as_ref().is_some_and(is_it) {
            self.current = self.previous.take().map(|c| Current {
                since: now,
                left: None,
                came: None,
                ..c
            });
            self.counters.from_store += 1;
        } else if let Some(kept) = self.store.take(&slot) {
            self.counters.from_store += 1;
            self.current = Some(Current {
                facts: kept.facts,
                poster_asked: true,
                ..Current::finished(kept.task, kept.preview, now)
            });
        } else if let Some(photo) = self.take_passed(&slot) {
            let patience = now + self.env.rules.ahead_patience;
            self.current = Some(Current {
                since: now,
                left: None,
                came: None,
                at_once,
                race_at: photo.by_ahead.then_some(patience),
                ..photo
            });
        } else if self.take_over_ahead(&slot) {
            self.counters.from_ahead += 1;
            let patience = self.env.rules.ahead_patience;
            self.current = self.ahead.take().map(|c| Current {
                since: now,
                at_once,
                race_at: Some(now + patience),
                ..c
            });
        } else {
            self.begin(now, item, Options::default(), at_once);
        }
        if let Some(current) = &mut self.current
            && current.preview.is_none()
            && let Some(cover) = self.store.take_cover(&slot)
        {
            // As after a reload: it stays until there is something of the document itself.
            (current.preview, current.tier) = (Some(Preview::Pages(cover.pages)), None);
            current.facts = cover.facts;
        }
        if self.current.as_ref().is_some_and(|c| c.preview.is_some()) {
            self.retire_previous();
            // It may have been made for another size.
            if self.needs_size() {
                self.resize_due = Some(now);
            }
            self.ask_poster();
        }
        // Whatever was being loaded ahead is only worth finishing if it is still near.
        let near = |c: &Current<P>| {
            let is = |(item, _): &(Item, bool)| item.location == c.task.item.location;
            self.near.iter().any(is)
        };
        if self.ahead.as_ref().is_some_and(|a| !near(a)) {
            self.cancel_ahead();
        }
        self.limit_documents();
        if !at_once {
            self.load_ahead(now);
        }
    }

    /// Whether the item in this slot is being loaded ahead, by a worker that has already begun.
    fn take_over_ahead(&mut self, slot: &Slot) -> bool {
        if self.ahead.as_ref().is_none_or(|a| a.slot() != *slot) {
            return false;
        }
        // Behind a decoder that hangs it would wait for ever, so then it starts anew in the foreground.
        let was_waiting = self.ahead_worker.clear(Lane::Open);
        if was_waiting {
            self.cancel_ahead();
        }
        !was_waiting
    }

    fn set_near(&mut self, near: Vec<Item>) {
        self.near = if self.env.rules.prefetch {
            nearest_first(near)
        } else {
            VecDeque::new()
        };
    }

    /// Starts loading an item. What the current one shows stays, if it is the same item.
    fn begin(&mut self, now: Instant, item: Item, options: Options, at_once: bool) {
        let task = self.task(item, options);
        let local = matches!(task.item.location, Location::Local(_));
        let covered = self.store.has_cover(&task.slot());
        let small = self.thumbs.get(&task.key.id).filter(|_| !covered);
        let thumbnail = covered || small.is_some();
        let kind = FileKind::from_name(&task.item.entry.name.display());
        if local && !thumbnail && has_thumbnail(kind) && !task.item.entry.kind.is_container() {
            self.ask_thumbnail(&task, false);
        }
        let depth = if at_once {
            Depth::Full { thumbnail }
        } else {
            Depth::Quick { thumbnail }
        };
        self.put(Lane::Open, &task, depth);
        let keeps = self.current.take();
        let mut new = Current {
            task,
            preview: small.map(Preview::Picture),
            tier: (thumbnail && !covered).then_some(Tier::Quick),
            facts: Vec::new(),
            old_preview: false,
            old_facts: false,
            stage: Stage::Opening,
            since: now,
            begun: now,
            ended: None,
            left: None,
            came: None,
            by_ahead: false,
            again: false,
            at_once,
            good: false,
            poster_asked: false,
            race_at: None,
            rival: None,
        };
        if let Some(old) = keeps {
            if old.preview.is_some() {
                (new.preview, new.tier) = (old.preview, None);
                new.old_preview = old.old_preview;
            }
            (new.facts, new.old_facts) = (old.facts, old.old_facts);
            // They may be the last thing that keeps a file open.
            self.workers.chore(move || drop((old.task, old.rival)));
        }
        self.current = Some(new);
    }

    /// Loads the current item anew, because its file is another one now.
    fn begin_again(&mut self, now: Instant, item: Item) {
        let Some(current) = &mut self.current else {
            return;
        };
        // It stays on the screen, but is not what the file is now.
        (current.old_preview, current.old_facts) = (true, true);
        let options = current.task.options.clone();
        current.cancel();
        self.stop_viewing();
        self.begin(now, item, options, true);
    }

    /// Starts loading the current item in the foreground, because the worker that began ahead gave up on it or takes
    /// long. Returns the task of that worker. When the item was selected stays.
    fn begin_over(&mut self, now: Instant, at_once: bool) -> Option<Arc<Task>> {
        let current = self.current.as_ref()?;
        let (task, since) = (current.task.clone(), current.since);
        self.begin(now, task.item.clone(), task.options.clone(), at_once);
        if let Some(current) = &mut self.current {
            current.since = since;
        }
        Some(task)
    }

    /// One of the two workers that load the current item has something to show, or knows why there is nothing. The other
    /// one isn't needed any more.
    fn settle_race(&mut self, winner: u64) {
        let Some(current) = &mut self.current else {
            return;
        };
        if !current.is(winner) {
            return;
        }
        current.race_at = None;
        let Some(rival) = current.rival.take() else {
            return;
        };
        let loser = if rival.number == winner {
            current.stage = Stage::Running; // the other one may have been waiting for a rest
            current.by_ahead = true;
            std::mem::replace(&mut current.task, rival)
        } else {
            rival
        };
        loser.cancel.cancel();
        self.workers.chore(move || drop(loser));
    }

    fn task(&mut self, item: Item, options: Options) -> Arc<Task> {
        self.numbers += 1;
        Arc::new(Task {
            number: self.numbers,
            key: Key {
                id: source::identity(&item.location, &item.entry),
                part: 0,
                px: self.px,
                dark: self.dark,
                cover: self.cover,
            },
            item,
            options,
            cancel: Cancel::new(),
            opened: OnceLock::new(),
        })
    }

    fn put(&mut self, lane: Lane, task: &Arc<Task>, depth: Depth) {
        let (job, tools) = (task.clone(), self.tools.clone());
        let rules = self.env.rules.clone();
        let run = move || match lane {
            Lane::Full => load::full(job, &tools, &rules),
            _ => load::open(job, depth, &tools, &rules),
        };
        let pool = if depth == Depth::Ahead {
            &mut self.ahead_worker
        } else {
            &mut self.workers
        };
        pool.put(
            lane,
            Job {
                cancel: task.cancel.clone(),
                place: source::root(&task.item.location),
                run: Box::new(run),
            },
        );
    }

    /// Asks the shell for a small picture: the one it has, or with `poster` one that it may have to make.
    fn ask_thumbnail(&self, task: &Arc<Task>, poster: bool) {
        let (Some(shell), Location::Local(path)) = (&self.env.thumbnails, &task.item.location)
        else {
            return;
        };
        let request = ThumbnailRequest {
            path: path.clone(),
            size: u32::from(self.px.0.max(self.px.1)).min(if poster { 1024 } else { 256 }),
            cached_only: !poster,
            cancel: task.cancel.clone(),
        };
        let (out, number) = (self.tools.out.clone(), task.number);
        let reply = move |image: bex_core::Result<bex_platform::Image>| {
            let bitmap = image.ok().and_then(|image| {
                Bitmap::from_premultiplied_bgra(image.width, image.height, image.pixels)
            });
            if let Some(bitmap) = bitmap {
                out.send(Event::Thumbnail {
                    number,
                    tint: poster.then(|| crate::audio::tint(&bitmap)).flatten(),
                    bitmap,
                    poster,
                });
            }
        };
        shell.thumbnail(request, Box::new(reply));
    }

    /// A video's card gets a picture from the shell. That can take a while and is done after everything else.
    fn ask_poster(&mut self) {
        let Some(current) = &mut self.current else {
            return;
        };
        let Some(opened) = current.task.opened.get() else {
            return;
        };
        let media = matches!(opened.kind, FileKind::Video | FileKind::Audio);
        let bare = match &current.preview {
            Some(Preview::Card(card)) => card.picture.is_none(),
            // Of an MP3 Bex reads the cover itself.
            Some(Preview::Sound(sound)) => sound.cover.is_none() && !sound.info.is_mp3(),
            _ => false,
        };
        let here = !current.task.item.entry.attrs.is_dehydrated();
        if media && bare && here && current.stage == Stage::Done && !current.poster_asked {
            current.poster_asked = true;
            let task = current.task.clone();
            self.ask_thumbnail(&task, true);
        }
    }

    /// The current item is no longer the one to show.
    fn leave(&mut self, now: Instant) {
        self.stop_viewing();
        self.reload = None;
        self.workers.clear(Lane::Open);
        self.workers.clear(Lane::Full);
        let Some(mut current) = self.current.take() else {
            return;
        };
        let goes_on = self.may_finish(&current);
        if current.stage != Stage::Done && !goes_on {
            current.cancel();
        }
        current.race_at = None;
        if let Some(rival) = current.rival.take() {
            self.workers.chore(move || drop(rival));
        }
        current.left = Some(now);
        let task = &current.task;
        // It must be possible to rename or delete it from now on. What goes on lets go of it at its end, and gives way to
        // an operation of Bex before.
        if let Some(opened) = task.opened.get()
            && !goes_on
        {
            let source = opened.source.clone();
            self.workers.chore(move || source.release());
        }
        if current.preview.is_some() {
            self.retire_previous();
            self.previous = Some(current);
        } else {
            self.retire(current);
        }
    }

    /// Whether an item that is left may be loaded to its end: a photo on a disk of this PC that a worker is at. With a
    /// key held, large ones would otherwise all be thrown away half done, and there would be nothing to see.
    fn may_finish(&self, left: &Current<P>) -> bool {
        let Task { item, opened, .. } = &*left.task;
        let opened = opened.get();
        let kind = opened.map(|opened| opened.kind);
        let kind = kind.unwrap_or_else(|| FileKind::from_name(&item.entry.name.display()));
        let near = matches!(item.location, Location::Local(_))
            && opened.is_none_or(|opened| opened.source.reach() == Reach::Local);
        let is_at_it = left.is_loading() && !matches!(left.stage, Stage::Due(_));
        if !(near && is_at_it && is_photo(kind) && left.rival.is_none() && !left.again) {
            return false;
        }
        // Then only its facts are missing, which takes no time. Otherwise one at a time, or the selected item would have
        // to wait for a worker.
        let others = self.previous.iter().chain(&self.passed);
        let mut others = others.filter(|c| c.is_loading() && c.tier != Some(Tier::Full));
        left.tier == Some(Tier::Full) || others.all(|c| c.by_ahead != left.by_ahead)
    }

    /// Takes back a photo that was left and is still being decoded.
    fn take_passed(&mut self, slot: &Slot) -> Option<Current<P>> {
        let is_it = |c: &Current<P>| c.is_loading() && c.slot() == *slot;
        if let Some(previous) = self.previous.take_if(|c| is_it(c)) {
            return Some(previous);
        }
        let at = self.passed.iter().position(is_it)?;
        Some(self.passed.swap_remove(at))
    }

    /// Something of a photo has come that is not selected any more. Shows it if there is nothing else to show and the
    /// selection still moves on. Returns whether it does.
    fn place_passed(&mut self, number: u64, now: Instant) -> bool {
        let Some(at) = self.passed.iter().position(|c| c.is(number)) else {
            // It is the one before, which has got a better picture.
            return self.is_empty() && self.previous.as_ref().is_some_and(|c| c.is(number));
        };
        let photo = self.passed.swap_remove(at);
        let newer = self.previous.as_ref().is_none_or(|p| p.left <= photo.left);
        if newer && self.is_empty() && now < self.moves_until() {
            self.retire_previous();
            self.previous = Some(Current {
                came: Some(now),
                ..photo
            });
            return true;
        }
        self.retire(photo);
        false
    }

    /// Stops the photos that were left and that this is true of, and closes their files.
    fn give_up_passed(&mut self, which: impl Fn(&Current<P>) -> bool) {
        for photo in self.passed.extract_if(.., |c| which(c)).collect::<Vec<_>>() {
            photo.cancel();
            let task = photo.task;
            self.workers.chore(move || {
                if let Some(opened) = task.opened.get() {
                    opened.source.release();
                }
            });
        }
    }

    /// Until when the selection counts as moving on, if nothing else is selected.
    fn moves_until(&self) -> Instant {
        let since = self.current.as_ref().map(|c| c.since);
        since.unwrap_or_else(Instant::now) + self.env.rules.hold_previous
    }

    fn retire_previous(&mut self) {
        if let Some(previous) = self.previous.take() {
            self.retire(previous);
        }
    }

    /// Keeps what may be wanted again and lets go of the rest.
    fn retire(&mut self, mut old: Current<P>) {
        let slot = old.slot();
        if old.old_facts {
            old.facts.clear();
        }
        if old.left.is_some() && old.is_loading() {
            if old.tier != Some(Tier::Full) {
                // Only something small came of it so far.
                old.tier = None;
                let small = old.preview.take();
                self.drop_elsewhere(small);
                self.passed.push(old);
            } else if old.task.key.px == self.px && !self.has(&slot) {
                self.late.push(old);
            } else {
                self.drop_elsewhere(old.preview);
            }
            return;
        }
        let Some(preview) = old.preview else {
            let task = old.task;
            self.workers.chore(move || drop(task));
            return;
        };
        let kept = Kept {
            preview,
            facts: old.facts,
            task: old.task,
        };
        if old.old_preview {
            return self.discard(kept); // nothing of it is kept as what the file is now
        }
        let (limit, most) = (self.env.rules.cache, self.env.rules.kept);
        let gone = if old.good && old.stage == Stage::Done {
            self.store.put(slot, kept, limit, most, &mut self.dropped)
        } else {
            vec![kept]
        };
        for kept in gone {
            self.let_go(kept);
        }
        self.limit_documents();
    }

    /// Closes the oldest documents when there are too many.
    fn limit_documents(&mut self) {
        let shown = self.shown_documents();
        let most = self.env.rules.documents.saturating_sub(shown);
        for kept in self.store.close_documents(most) {
            self.let_go(kept);
        }
    }

    /// Documents that are on screen: one, or two for a moment.
    fn shown_documents(&self) -> usize {
        let shown = [&self.current, &self.previous].into_iter().flatten();
        let preview = shown.filter_map(|c| c.preview.as_ref());
        preview.filter(|p| p.is_document()).count()
    }

    /// Closes a document, or drops something else that was kept. The first page of a document stays.
    fn let_go(&mut self, kept: Kept<P>) {
        let mut all = vec![kept];
        while let Some(mut kept) = all.pop() {
            if let Some(cover) = remember(&mut kept) {
                let (limit, most) = (self.env.rules.cache, self.env.rules.kept);
                let (slot, dropped) = (kept.task.slot(), &mut self.dropped);
                all.extend(self.store.put_cover(slot, cover, limit, most, dropped));
            }
            self.discard(kept);
        }
    }

    fn discard(&mut self, kept: Kept<P>) {
        self.drop_elsewhere(Some(kept.preview));
        // The source may be the last thing that keeps a file open.
        let task = kept.task;
        self.workers.chore(move || drop(task));
    }

    /// Pictures go to the UI, and what may close files is dropped on a worker.
    fn drop_elsewhere(&mut self, preview: Option<Preview<P>>) {
        let rest = preview.and_then(|preview| preview.let_go(&mut self.dropped));
        if let Some(rest) = rest {
            self.workers.chore(move || drop(rest));
        }
    }

    fn cancel_ahead(&mut self) {
        self.ahead_worker.clear(Lane::Open);
        if let Some(ahead) = self.ahead.take() {
            ahead.task.cancel.cancel();
            self.retire(ahead);
        }
    }

    fn restart(&mut self, options: Options) {
        let now = Instant::now();
        let Some(current) = &self.current else { return };
        let item = current.task.item.clone();
        current.cancel();
        self.stop_viewing();
        self.begin(now, item, options, true);
        self.arm();
    }

    /// Gives up on what has no facts yet.
    fn forget_late(&mut self) {
        for late in std::mem::take(&mut self.late) {
            late.cancel();
            self.retire(late);
        }
    }

    /// The preview of the current item, if that is what is shown.
    fn shown(&self) -> Option<&Preview<P>> {
        self.current.as_ref()?.preview.as_ref()
    }

    fn stop_viewing(&mut self) {
        self.workers.clear(Lane::View);
        (self.viewed, self.reload_after) = (None, None);
        if let Some(viewing) = self.viewing.take() {
            viewing.cancel.cancel();
        }
    }

    /// Loads a part of the current document, unless that is happening or has been tried.
    fn want(&mut self, want: Want, doc: Doc) {
        let Some(current) = &self.current else { return };
        if let Some(viewing) = &self.viewing {
            // It is of use, so let it finish: the next frame asks for the rest.
            if viewing.want.overlaps(&want) {
                return;
            }
            viewing.cancel.cancel();
        }
        if let Some((last, ok, times)) = &mut self.viewed
            && *last == want
        {
            *times += 1;
            // Text gets its colours bit by bit. What failed, or brings nothing, isn't tried for ever.
            let goes_on = *ok && matches!(want, Want::Lines(_)) && *times < 100;
            if !goes_on {
                return;
            }
        }
        self.numbers += 1;
        let (ticket, cancel) = (self.numbers, Cancel::new());
        let (task, out) = (current.task.clone(), self.tools.out.clone());
        let (wanted, flag) = (want.clone(), cancel.clone());
        self.workers.put(
            Lane::View,
            Job {
                cancel: cancel.clone(),
                place: source::root(&current.task.item.location),
                run: Box::new(move || load::view(&task, &doc, &wanted, ticket, &flag, &out)),
            },
        );
        self.viewing = Some(Viewing {
            ticket,
            want,
            cancel,
            since: Instant::now(),
        });
        self.arm();
    }

    fn take_in(&mut self, event: Event, now: Instant) -> bool {
        match event {
            Event::Opened { task, goes_on } => {
                let rules = &self.env.rules;
                let (rest, heavy_rest) = (rules.rest, rules.heavy_rest);
                // Of two that load the same, the one of the foreground has the say about when it goes on.
                if let Some(current) = self.of(task.number)
                    && current.task.number == task.number
                {
                    if current.left.is_some() {
                        let local = |o: &load::Opened| o.source.reach() == Reach::Local;
                        if goes_on && task.opened.get().is_some_and(local) {
                            current.stage = Stage::Running;
                        } else {
                            // It would only begin to decode once the selection rests, or is not on this PC.
                            self.give_up(task.number);
                        }
                        return false;
                    }
                    let heavy = task.opened.get().is_some_and(|o| o.cost == Cost::Heavy);
                    current.stage = if goes_on {
                        Stage::Running
                    } else if heavy {
                        Stage::Due(current.since + heavy_rest)
                    } else if current.at_once {
                        Stage::Due(current.since)
                    } else {
                        Stage::Due(current.since + rest)
                    };
                }
                false
            }
            Event::Content {
                task,
                tier,
                content,
            } => {
                let preview = Preview::new(content, &*self.convert);
                self.take_content(&task, tier, preview, now)
            }
            Event::Facts { task, facts } => {
                let is_current = self.is_current(task.number);
                if let Some(current) = self.of(task.number) {
                    (current.facts, current.old_facts) = (facts, false);
                } else if let Some(late) = self.late.iter_mut().find(|c| c.is(task.number)) {
                    late.facts = facts;
                }
                is_current
            }
            Event::Done { task, tier, result } => self.take_end(&task, tier, result, now),
            Event::Skipped { task } => {
                if let Some(current) = &mut self.current
                    && let Some(rival) = current.rival.take_if(|r| r.number == task.number)
                {
                    self.workers.chore(move || drop(rival)); // the foreground is at it already
                } else if self.is_current(task.number) {
                    // It has been selected in the meantime, so load it like any other: while a key is held, not in full.
                    let at_once = self.current.as_ref().is_some_and(|c| c.at_once);
                    self.begin_over(now, at_once);
                } else if self.passed.iter().any(|c| c.is(task.number)) {
                    self.give_up(task.number);
                } else if let Some(skipped) = self.ahead.take_if(|a| a.is(task.number)) {
                    self.retire(skipped);
                    self.load_ahead(now);
                }
                false
            }
            Event::Thumbnail {
                number,
                bitmap,
                poster,
                tint,
            } => self.take_thumbnail(number, (bitmap, tint), poster, now),
            Event::Page {
                number,
                page,
                px,
                result,
            } => {
                let (visible, most) = (self.visible.clone(), self.env.rules.pages);
                let drawn = result.map(|bitmap| Drawn {
                    picture: Picture::new(bitmap, &*self.convert),
                    px,
                });
                let is_current = self.is_current(number);
                // It is not the page that is at fault. The document is loaded again, and until then nothing is said.
                if is_current
                    && drawn.is_err()
                    && self.current.as_ref().is_some_and(|c| is_outdated(&c.task))
                {
                    self.load_anew(now);
                    return false;
                }
                let mut dropped = std::mem::take(&mut self.dropped);
                let pages = self.of(number).and_then(|c| c.preview.as_mut());
                match (pages, drawn) {
                    (Some(Preview::Pages(pages)), Ok(drawn)) => {
                        pages.add(page, drawn, &visible, most, &mut dropped);
                    }
                    (Some(Preview::Pages(pages)), Err(e)) => {
                        log::debug!("page {page}: {e}");
                        pages.fail(page, &mut dropped);
                    }
                    (_, Ok(drawn)) => dropped.push(drawn.picture.image),
                    (_, Err(_)) => {}
                }
                self.dropped = dropped;
                is_current
            }
            Event::Grown { number } => self.is_current(number),
            Event::Viewed { ticket, ok } => {
                let Some(viewing) = self.viewing.take_if(|v| v.ticket == ticket) else {
                    return false;
                };
                if matches!(viewing.want, Want::Lines(_)) {
                    self.reload_after = Some(now + 4 * viewing.since.elapsed());
                }
                if let Want::Better(done, _) = &viewing.want
                    && let Some(current) = &mut self.current
                    && let Some(Preview::Pages(pages)) = &mut current.preview
                {
                    pages.finished.extend(done);
                }
                let current = self.current.as_ref();
                if !ok && current.is_some_and(|current| is_outdated(&current.task)) {
                    self.load_anew(now);
                }
                match &mut self.viewed {
                    Some((last, was_ok, _)) if *last == viewing.want => *was_ok = ok,
                    viewed => *viewed = Some((viewing.want, ok, 0)),
                }
                true
            }
        }
    }

    fn is_current(&self, number: u64) -> bool {
        self.current.as_ref().is_some_and(|c| c.is(number))
    }

    /// The item that a task is loading: the current one, the one loaded ahead, or one that was left and may finish.
    fn of(&mut self, number: u64) -> Option<&mut Current<P>> {
        let previous = self.previous.as_mut().filter(|c| c.is_loading());
        [&mut self.current, &mut self.ahead]
            .into_iter()
            .flatten()
            .chain(previous)
            .chain(&mut self.passed)
            .find(|c| c.is(number))
    }

    /// Stops one that was left.
    fn give_up(&mut self, number: u64) {
        if let Some(previous) = &self.previous
            && previous.is(number)
        {
            previous.cancel(); // what there is of it stays for its time
        }
        self.give_up_passed(|c| c.is(number));
    }

    fn take_content(
        &mut self,
        task: &Arc<Task>,
        tier: Tier,
        mut preview: Preview<P>,
        now: Instant,
    ) -> bool {
        let id = task.key.id.clone();
        // Small pictures are kept apart: they outlive the large one.
        if tier == Tier::Quick
            && let Preview::Picture(picture) = preview
        {
            let limit = self.env.rules.thumbnails;
            preview = Preview::Picture(self.thumbs.put(id, picture, limit, &mut self.dropped));
        }
        let is_current = self.is_current(task.number);
        if tier == Tier::Full {
            self.settle_race(task.number);
        }
        let Some(current) = self.of(task.number) else {
            // Too late to be shown, but not to be kept: the work is done, up to the facts.
            if let Preview::Picture(_) = &preview
                && tier == Tier::Full
                && task.key.px == self.px
                && !self.has(&task.slot())
            {
                self.late.push(Current {
                    stage: Stage::Running,
                    ..Current::finished(task.clone(), preview, now)
                });
            } else {
                self.drop_elsewhere(Some(preview));
            }
            return false;
        };
        // Nothing gets worse: neither after the full tier has answered, nor while the same file is loaded anew.
        if tier == Tier::Quick && current.preview.is_some() && current.tier != Some(Tier::Quick) {
            self.drop_elsewhere(Some(preview));
            return false;
        }
        let old = current.preview.take();
        let old_tier = current.tier.replace(tier);
        let outdated = std::mem::take(&mut current.old_preview);
        let mut gone = None;
        let mut taken = false;
        let own = |small: Picture<P>| Picture {
            shared: false,
            ..small
        };
        // A small picture stays of use: as a card's picture, and until the first page has been drawn.
        match (old, &mut preview) {
            (Some(Preview::Picture(small)), Preview::Card(card))
                if card.picture.is_none() && old_tier == Some(Tier::Quick) =>
            {
                taken = small.shared;
                card.picture = Some(own(small));
            }
            (Some(Preview::Picture(small)), Preview::Pages(pages))
                if old_tier == Some(Tier::Quick) =>
            {
                taken = small.shared;
                pages.cover = Some(own(small));
            }
            // The same document as the last time, open again. What is known of its first page stays until that is drawn.
            (Some(Preview::Pages(mut old)), Preview::Pages(new))
                if old.is_remembered() && !outdated =>
            {
                (new.cover, new.cover_is_kept) = (old.take_first(), true);
            }
            // The same file at another size, or with other tags. Its cover stays until the new one is there.
            (Some(Preview::Sound(mut old)), Preview::Sound(new))
                if new.cover_follows && new.cover.is_none() =>
            {
                (new.cover, new.tint) = (old.cover.take(), old.tint);
            }
            // The same document, further on. Its pages stay.
            (Some(Preview::Pages(old)), Preview::Pages(new)) if Arc::ptr_eq(&old.doc, &new.doc) => {
                *new = old;
            }
            (old, _) => gone = old,
        }
        current.preview = Some(preview);
        if is_current {
            self.viewed = None;
            self.retire_previous();
        }
        if taken {
            self.thumbs.give(&task.key.id);
        }
        self.drop_elsewhere(gone);
        is_current || self.place_passed(task.number, now)
    }

    fn take_thumbnail(
        &mut self,
        number: u64,
        (bitmap, tint): (Bitmap, Option<[u8; 3]>),
        poster: bool,
        now: Instant,
    ) -> bool {
        let is_current = self.is_current(number);
        let convert = self.convert.clone();
        let Some(current) = self.of(number) else {
            return false;
        };
        // A card gets it whenever it comes: one that says that a file is too large, for example.
        if let Some(Preview::Card(card)) = &mut current.preview
            && card.picture.is_none()
        {
            card.picture = Some(Picture::new(bitmap, &*convert));
            return is_current;
        }
        if let Some(Preview::Sound(sound)) = &mut current.preview
            && sound.cover.is_none()
            && poster
        {
            sound.tint = tint;
            sound.cover = Some(Picture::new(bitmap, &*convert));
            return is_current;
        }
        if poster {
            return false;
        }
        let better = match (&current.preview, current.tier) {
            (None, _) => true,
            (Some(Preview::Picture(old)), Some(Tier::Quick)) => {
                old.size.0 * old.size.1 < bitmap.width() * bitmap.height()
            }
            _ => false,
        };
        let task = current.task.clone();
        let new = Preview::Picture(Picture::new(bitmap, &*self.convert));
        if better {
            self.take_content(&task, Tier::Quick, new, now)
        } else {
            self.drop_elsewhere(Some(new));
            false
        }
    }

    fn take_end(
        &mut self,
        task: &Arc<Task>,
        tier: Tier,
        result: Result<(), Fail>,
        now: Instant,
    ) -> bool {
        if tier == Tier::Quick && result.is_ok() {
            return false;
        }
        if let Some(previous) = &mut self.previous
            && previous.is(task.number)
            && previous.is_loading()
        {
            previous.good = result.is_ok() && previous.tier == Some(Tier::Full);
            previous.stage = Stage::Done;
            return false;
        }
        if self.passed.iter().any(|c| c.is(task.number)) {
            self.give_up(task.number); // it has ended without a picture
            return false;
        }
        if let Some(late) = self.late.iter().position(|c| c.is(task.number)) {
            let mut late = self.late.swap_remove(late);
            (late.stage, late.good) = (Stage::Done, result.is_ok() && !self.has(&late.slot()));
            self.retire(late);
            return false;
        }
        if let Err(Fail::Cancelled) = result {
            return false;
        }
        let is_current = self.is_current(task.number);
        self.settle_race(task.number);
        let Some(current) = self.of(task.number) else {
            return false;
        };
        (current.stage, current.ended) = (Stage::Done, Some(now));
        match result {
            Ok(()) => {
                current.good = current.tier == Some(Tier::Full);
                if !current.good {
                    log::warn!("a provider succeeded without showing anything");
                    self.fail(task, Fail::Damaged, now);
                }
            }
            // The file was replaced while it was read. That is no reason for a card with an error: the listing follows in
            // a moment, and until then what was there stays.
            Err(_) if is_current && is_outdated(task) => self.load_anew(now),
            Err(fail) => {
                log::debug!("no preview of {}: {fail}", task.item.entry.name.display());
                // Half a list is better than none. Half a picture never gets here.
                if current.tier != Some(Tier::Full) {
                    self.fail(task, fail, now);
                }
            }
        }
        if is_current {
            self.ask_poster();
            if self.needs_size() {
                self.resize_due.get_or_insert(now);
            }
        } else if let Some(done) = self.ahead.take() {
            // Most neighbours are never looked at, and other programs may want them.
            if let Some(opened) = task.opened.get() {
                let source = opened.source.clone();
                self.workers.chore(move || source.release());
            }
            self.retire(done);
            self.load_ahead(now);
        }
        is_current
    }

    /// The current file is another one now. Loads it as if the listing had said so, which can take long on a share or
    /// has happened already.
    fn load_anew(&mut self, now: Instant) {
        if let Some(current) = &self.current
            && self.reload.is_none()
        {
            self.reload = Some(Reload {
                item: current.task.item.clone(),
                first: now,
                last: now,
            });
        }
    }

    /// Shows a card that says why there is no preview.
    fn fail(&mut self, task: &Arc<Task>, fail: Fail, now: Instant) {
        let info = explain(fail, task);
        // Nothing that will be different the next time is kept.
        let lasting = !matches!(
            info.reason,
            Some(CardReason::ReadFailed(_) | CardReason::TookTooLong)
        );
        let card = Preview::Card(Card {
            info,
            picture: None,
        });
        self.take_content(task, Tier::Full, card, now);
        if let Some(current) = self.of(task.number) {
            current.good = lasting;
        }
    }

    /// Whether the current picture was made for another size or theme than it is shown in now.
    fn needs_size(&self) -> bool {
        let Some(current) = &self.current else {
            return false;
        };
        if current.stage != Stage::Done || current.tier != Some(Tier::Full) {
            return false;
        }
        let key = &current.task.key;
        let kind = current.task.opened.get().map(|o| o.kind);
        if key.dark != self.dark && is_themed(&current.task) {
            return true;
        }
        match &current.preview {
            Some(Preview::Picture(picture)) if key.px != self.px => {
                let (had, has) = (key.px, self.px);
                // A picture that didn't fill its box was not shrunk, and fits as it is into any larger one.
                let whole = picture.size.0 < had.0.into() && picture.size.1 < had.1.into();
                let fits = picture.size.0 <= has.0.into() && picture.size.1 <= has.1.into();
                kind == Some(FileKind::Svg) || !(whole && fits)
            }
            Some(Preview::Sound(sound)) => {
                let had = cover_side(key.px, key.cover);
                let has = cover_side(self.px, self.cover);
                sound.cover.as_ref().is_some_and(|cover| {
                    let side = cover.size.0.max(cover.size.1);
                    had != has && (side >= had.into() || side > has.into())
                })
            }
            Some(Preview::Card(_)) => key.px != self.px && kind == Some(FileKind::Font),
            _ => false,
        }
    }

    /// Does what is due. Returns whether the view has changed.
    fn tick(&mut self, now: Instant) -> bool {
        let is_due = |due: Option<Instant>| due.is_some_and(|due| due <= now);
        let mut changed = false;
        if is_due(self.reload_due())
            && let Some(reload) = self.reload.take()
        {
            self.begin_again(now, reload.item);
        }
        if let Some(current) = &mut self.current
            && current.race_at.take_if(|at| *at <= now).is_some()
            && current.stage != Stage::Done
            && current.tier != Some(Tier::Full)
        {
            log::debug!("loading ahead takes long; the foreground begins too");
            let rival = self.begin_over(now, true);
            if let Some(current) = &mut self.current {
                current.rival = rival;
            }
        }
        if let Some(current) = &mut self.current
            && let Stage::Due(due) = current.stage
            && due <= now
        {
            current.stage = Stage::Running;
            let task = current.task.clone();
            self.put(Lane::Full, &task, Depth::Full { thumbnail: true });
        }
        if is_due(self.resize_due) && self.current.as_ref().is_none_or(|c| c.stage == Stage::Done) {
            self.resize_due = None;
            if self.needs_size() {
                self.decode_again(now);
            }
        }
        if is_due(self.ahead_due) {
            self.ahead_due = None;
            self.load_ahead(now);
        }
        if is_due(self.idle_due) {
            self.idle_due = None;
            self.forget_late();
            let rules = &self.env.rules;
            let (limit, most) = (rules.idle_cache, rules.kept / 4);
            for kept in self.store.shrink(limit, most, &mut self.dropped) {
                self.let_go(kept);
            }
            // First pages may have been kept of those.
            for kept in self.store.shrink(limit, most, &mut self.dropped) {
                self.discard(kept);
            }
            let limit = self.env.rules.thumbnails / 4;
            self.thumbs.shrink(limit, &mut self.dropped);
            let blocks = self.env.blocks.clone();
            self.workers.chore(move || blocks.clear());
            self.grammars_due = None;
            self.workers.chore(crate::text::forget_grammars);
            changed = true; // there are pictures to free
        }
        if is_due(self.grammars_due) {
            self.grammars_due = None;
            self.workers.chore(crate::text::forget_grammars);
        }
        if self.previous.is_some() && now >= self.hold_until() {
            self.retire_previous();
            changed = true;
        }
        if !self.passed.is_empty() {
            let (rests, most) = (now >= self.moves_until(), self.env.rules.finish_passed);
            self.give_up_passed(|c| rests || c.left.is_none_or(|left| now >= left + most));
        }
        // What was ready before the spinner's time never shows one, so only its coming is a change.
        if self.is_empty() && now >= self.spinner_at() {
            changed = true;
        }
        let rules = &self.env.rules;
        if self.workers.check(now, rules.stuck, rules.most_stuck) == Health::Stuck {
            self.stop_viewing();
            self.workers.clear(Lane::Open);
            self.workers.clear(Lane::Full);
            if let Some(current) = &self.current
                && current.stage != Stage::Done
            {
                let task = current.task.clone();
                let took = Fail::Blocked(TOO_LONG);
                changed |= self.take_end(&task, Tier::Full, Err(took), now);
            }
        }
        let rules = &self.env.rules;
        if self.ahead_worker.check(now, rules.stuck, rules.most_stuck) == Health::Stuck {
            // Until one of those that hang comes back, there is nobody to load anything ahead.
            self.near.clear();
            self.cancel_ahead();
        }
        changed
    }

    /// When the current item is loaded again because its file has changed.
    fn reload_due(&self) -> Option<Instant> {
        let (reload, current) = (self.reload.as_ref()?, self.current.as_ref()?);
        let rules = &self.env.rules;
        let rested = (reload.last + rules.reload_rest).min(reload.first + rules.reload_most);
        let earliest = match (current.stage, current.ended) {
            (Stage::Done, None) => rested,
            (Stage::Done, Some(ended)) => {
                ended + 4 * ended.saturating_duration_since(current.begun)
            }
            // A file that changes faster than it loads would never get to show anything.
            _ => current.begun + rules.reload_patience,
        };
        // The same goes for the lines on the screen, which a view asks for after the load: on a slow share they would
        // never come if every change of the file gave up reading them.
        let lines = match &self.viewing {
            Some(viewing) if matches!(viewing.want, Want::Lines(_)) => {
                Some(viewing.since + rules.reload_patience)
            }
            _ => self.reload_after,
        };
        Some(rested.max(earliest).max(lines.unwrap_or(earliest)))
    }

    /// Decodes the current picture for the size and theme of now. The old one is stretched meanwhile.
    fn decode_again(&mut self, now: Instant) {
        let Some(current) = &self.current else { return };
        let (item, options) = (current.task.item.clone(), current.task.options.clone());
        let opened = current.task.opened.get().cloned();
        let task = self.task(item, options);
        if let Some(opened) = opened {
            let _ = task.opened.set(opened);
        }
        if let Some(current) = &mut self.current {
            current.task = task.clone();
            current.again = true;
            (current.stage, current.begun) = (Stage::Running, now);
            self.put(Lane::Full, &task, Depth::Full { thumbnail: true });
        }
    }

    /// Loads the next neighbour that isn't there yet.
    fn load_ahead(&mut self, now: Instant) {
        if self.ahead.is_some() || self.ahead_due.is_some() {
            return;
        }
        while let Some((item, nearest)) = self.near.pop_front() {
            let id = source::identity(&item.location, &item.entry);
            let slot = Slot { id, show_as: None };
            let shown = [&self.current, &self.previous];
            let shown = shown.into_iter().flatten().any(|c| c.slot() == slot)
                || self.passed.iter().any(|c| c.slot() == slot);
            let kind = FileKind::from_name(&item.entry.name.display());
            // Quick to rule out: nothing is touched that isn't here or costs a download.
            let here = matches!(item.location, Location::Local(_))
                && !item.entry.kind.is_container()
                && !item.entry.attrs.intersects(Attrs::APP_ALIAS)
                && !item.entry.attrs.is_dehydrated();
            if shown || !here || is_plain(kind) || self.store.has(&slot) {
                continue;
            }
            // Few documents are open at once. The nearest may push out the one behind, but not the other way round.
            let documents = self.store.documents() + self.shown_documents();
            if is_document(kind) && !nearest && documents >= self.env.rules.documents {
                continue;
            }
            let task = self.task(item, Options::default());
            self.put(Lane::Open, &task, Depth::Ahead);
            self.ahead = Some(Current {
                task,
                preview: None,
                tier: None,
                facts: Vec::new(),
                old_preview: false,
                old_facts: false,
                stage: Stage::Running,
                since: now,
                begun: now,
                ended: None,
                left: None,
                came: None,
                by_ahead: true,
                again: false,
                at_once: true,
                good: false,
                poster_asked: false,
                race_at: None,
                rival: None,
            });
            return;
        }
    }

    /// Whether there is a finished preview for this slot, shown or kept.
    fn has(&self, slot: &Slot) -> bool {
        let shown = [&self.current, &self.previous].into_iter().flatten();
        let mut finished = shown.filter(|c| c.stage == Stage::Done && c.good);
        finished.any(|c| c.slot() == *slot) || self.store.has(slot)
    }

    fn is_empty(&self) -> bool {
        self.current.as_ref().is_some_and(|c| c.preview.is_none())
    }

    /// When loading the current item could begin.
    fn could_begin(&self) -> Instant {
        let rules = &self.env.rules;
        match &self.current {
            Some(c) if c.at_once => c.since,
            Some(c) => c.since + rules.rest,
            None => Instant::now(),
        }
    }

    /// How long the preview of the item before may stay.
    fn hold_until(&self) -> Instant {
        let hold = self.env.rules.hold_previous;
        let previous = self.previous.as_ref();
        if let Some(came) = previous.and_then(|previous| previous.came) {
            return (came + hold).min(self.moves_until());
        }
        let left = previous.and_then(|previous| previous.left);
        left.unwrap_or_else(|| self.could_begin()) + hold
    }

    fn spinner_at(&self) -> Instant {
        self.could_begin() + self.env.rules.spinner
    }

    fn view_at(&self, now: Instant) -> View<'_, P> {
        let Some(current) = &self.current else {
            return View {
                item: None,
                kind: None,
                preview: None,
                preview_of: None,
                outdated: None,
                is_old: false,
                facts: &[],
                state: State::Nothing,
            };
        };
        let kind = |c: &Current<P>| match (c.task.opened.get(), &c.preview) {
            (Some(opened), _) => Some(opened.kind),
            (None, Some(Preview::Pages(pages))) => pages.remembered,
            _ => None,
        };
        let mut view = View {
            item: Some(&current.task.item),
            kind: kind(current),
            preview: current.preview.as_ref(),
            preview_of: current.preview.as_ref().map(|_| &current.task.item),
            outdated: None,
            is_old: current.old_preview,
            facts: &current.facts,
            state: match current.stage {
                Stage::Done => State::Ready,
                _ => State::Loading,
            },
        };
        if view.preview.is_none() {
            let previous = self.previous.as_ref().filter(|p| p.preview.is_some());
            view.state = if let Some(previous) = previous
                && now < self.hold_until()
            {
                view.preview = previous.preview.as_ref();
                view.is_old = previous.old_preview;
                view.preview_of = Some(&previous.task.item);
                view.kind = kind(previous);
                view.outdated = previous.left.map(|at| now.saturating_duration_since(at));
                State::Previous
            } else if now < self.spinner_at() {
                State::Waiting
            } else {
                State::Slow
            };
        }
        view
    }

    /// Sets the alarm for the next moment at which something is due.
    fn arm(&mut self) {
        let now = Instant::now();
        let mut next = [
            self.ahead_due,
            self.idle_due,
            self.grammars_due,
            self.reload_due(),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ];
        if let Some(current) = &self.current {
            if current.stage == Stage::Done {
                next[4] = self.resize_due;
            }
            if let Stage::Due(due) = current.stage {
                next[5] = Some(due);
            }
            if self.is_empty() {
                next[6] = [self.hold_until(), self.spinner_at()]
                    .into_iter()
                    .find(|at| *at > now);
            }
        }
        next[7] = self.current.as_ref().and_then(|c| c.race_at);
        let stuck = self.env.rules.stuck;
        next[8] = self.workers.check_at(now, stuck);
        next[9] = self.ahead_worker.check_at(now, stuck);
        let most = self.env.rules.finish_passed;
        let passed = self.passed.iter().filter_map(|c| c.left);
        next[10] = passed
            .min()
            .map(|left| (left + most).min(self.moves_until()));
        self.alarm.set(next.into_iter().flatten().min());
    }
}

impl<P> Drop for Session<P> {
    fn drop(&mut self) {
        let shown = [&self.current, &self.ahead, &self.previous].into_iter();
        for current in shown.flatten().chain(&self.passed) {
            current.cancel();
        }
        if let Some(viewing) = &self.viewing {
            viewing.cancel.cancel();
        }
    }
}

impl<P> Current<P> {
    fn slot(&self) -> Slot {
        self.task.slot()
    }

    /// Whether this is what the task with this number loads.
    fn is(&self, number: u64) -> bool {
        self.task.number == number || self.rival.as_ref().is_some_and(|r| r.number == number)
    }

    /// Whether a worker is at it, or will be, and nobody has told it to stop.
    fn is_loading(&self) -> bool {
        self.stage != Stage::Done && !self.task.cancel.is_cancelled()
    }

    fn cancel(&self) {
        self.task.cancel.cancel();
        if let Some(rival) = &self.rival {
            rival.cancel.cancel();
        }
    }

    fn finished(task: Arc<Task>, preview: Preview<P>, now: Instant) -> Self {
        Self {
            task,
            preview: Some(preview),
            tier: Some(Tier::Full),
            facts: Vec::new(),
            old_preview: false,
            old_facts: false,
            stage: Stage::Done,
            since: now,
            begun: now,
            ended: None,
            left: None,
            came: None,
            by_ahead: false,
            again: false,
            at_once: true,
            good: true,
            poster_asked: false,
            race_at: None,
            rival: None,
        }
    }
}

impl Task {
    fn slot(&self) -> Slot {
        Slot {
            id: self.key.id.clone(),
            show_as: self.options.show_as,
        }
    }
}

/// The rule that is named when a decoder hangs.
const TOO_LONG: &str = "took-too-long";

/// Pictures that are decoded in one go and take long when they are large.
fn is_photo(kind: FileKind) -> bool {
    use FileKind::*;
    matches!(
        kind,
        Jpeg | Png | Bmp | WebP | Heif | Avif | JpegXl | CameraRaw
    )
}

/// What to keep of a document that is closed. Nothing if it is not on a disk of this PC, if the person was asked for a
/// password or anything else to see it, or if the file is another one by now.
fn remember<P>(kept: &mut Kept<P>) -> Option<Cover<P>> {
    let Preview::Pages(pages) = &mut kept.preview else {
        return None;
    };
    let Task {
        item,
        opened,
        options,
        ..
    } = &*kept.task;
    let kind = match opened.get() {
        Some(opened) if opened.source.reach() == Reach::Local && !is_outdated(&kept.task) => {
            opened.kind
        }
        Some(_) => return None,
        // Left before it was open again.
        None => pages.remembered?,
    };
    let local = matches!(item.location, Location::Local(_));
    if !local || *options != Options::default() {
        return None;
    }
    Some(Cover {
        pages: pages.remember(kind)?,
        facts: std::mem::take(&mut kept.facts),
    })
}

/// Kinds that Windows makes thumbnails of.
fn has_thumbnail(kind: FileKind) -> bool {
    use FileKind::*;
    matches!(
        kind,
        Jpeg | Png
            | Gif
            | Bmp
            | Tiff
            | WebP
            | Heif
            | Avif
            | JpegXl
            | CameraRaw
            | Pdf
            | Pptx
            | Video
    )
}

/// Kinds that stay open while they are shown.
fn is_document(kind: FileKind) -> bool {
    use FileKind::*;
    matches!(kind, Pdf | Pptx | Xlsx | OtherSheet | Csv | Tsv)
}

/// Text is on the screen as soon as its file is open, so nothing is won by opening it before.
fn is_plain(kind: FileKind) -> bool {
    use FileKind::*;
    matches!(kind, Text | Code | Json | Xml | Log)
}

fn nearest_first(near: Vec<Item>) -> VecDeque<(Item, bool)> {
    let near = near.into_iter().enumerate();
    near.map(|(at, item)| (item, at == 0)).collect()
}

/// Whether the file that this task has open is not the one of that name any more.
fn is_outdated(task: &Task) -> bool {
    task.opened
        .get()
        .is_some_and(|opened| opened.source.is_outdated())
}

/// Whether what is drawn depends on the theme.
fn is_themed(task: &Task) -> bool {
    let kind = task.opened.get().map(|o| o.kind);
    matches!(kind, Some(FileKind::Font))
}

/// From an error to a card with the reason and what can be done about it.
fn explain(fail: Fail, task: &Task) -> InfoCard {
    use CardAction::*;
    let (reason, actions): (_, &[CardAction]) = match fail {
        Fail::Cancelled | Fail::Unsupported => (CardReason::NoPreview, &[ShowAsHex]),
        Fail::Encrypted => {
            let wrong = task.options.password.is_some();
            (CardReason::NeedsPassword(wrong), &[EnterPassword])
        }
        Fail::Damaged => (CardReason::Damaged, &[ShowAsHex]),
        Fail::TooLarge(len) => (CardReason::TooLarge(len), &[LoadAnyway]),
        Fail::Blocked("placeholder") => (
            CardReason::NotOnThisDevice(task.item.entry.size),
            &[LoadAnyway],
        ),
        Fail::Blocked(TOO_LONG | "time") => (CardReason::TookTooLong, &[]),
        Fail::Blocked(rule) => (CardReason::Blocked(rule.into()), &[ShowAsHex]),
        Fail::Io(e) => {
            let in_archive = matches!(task.item.location, Location::Archive { .. });
            (unreadable(e, in_archive), &[])
        }
    };
    InfoCard {
        reason: Some(reason),
        actions: actions.to_vec(),
        ..InfoCard::default()
    }
}

/// What an error at reading means for a person. Its text says nothing to anybody but us, and is in the log.
pub(crate) fn unreadable(error: std::io::Error, in_archive: bool) -> CardReason {
    use bex_core::{ErrorKind, Reason};
    let error = bex_core::Error::from(error);
    CardReason::ReadFailed(match (error.reason(), error.kind()) {
        (Some(Reason::Damaged), _) => return CardReason::Damaged,
        (Some(Reason::Archived), _) => Unreadable::Archived,
        (_, ErrorKind::NotFound) => Unreadable::Gone,
        (_, ErrorKind::Auth) if in_archive => Unreadable::LockedArchive,
        (_, ErrorKind::AccessDenied | ErrorKind::Auth) => Unreadable::NoPermission,
        (_, ErrorKind::InUse) => Unreadable::InUse,
        (_, ErrorKind::Offline) => Unreadable::OutOfReach,
        _ => Unreadable::Other,
    })
}

#[cfg(test)]
mod tests;
